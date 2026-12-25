#include "analyze.h"
#include <clang/AST/RecursiveASTVisitor.h>
#include <clang/Basic/Version.h>
#include <clang/Frontend/ASTUnit.h>
#include <clang/Lex/Lexer.h>
#include <clang/Tooling/Tooling.h>
#include <llvm/Support/JSON.h>
#include <llvm/Support/SHA256.h>
#include <llvm/ADT/StringExtras.h>

namespace
{
	using namespace clang;
	using namespace llvm::json;

	// Copy a byte range while the source manager still owns its buffers.
	Object location(const SourceManager& manager, const SourceLocation position, const unsigned length)
	{
		const auto offset = manager.getFileOffset(position);
		return Object{
			{"path", manager.getFilename(position).str()},
			{"line", manager.getSpellingLineNumber(position)},
			{"column", manager.getSpellingColumnNumber(position)},
			{"start", offset},
			{"end", offset + length}
		};
	}

	/**
	 * Preserve diagnostics even if Clang could not construct an AST.
	 */
	class Diagnostics final : public DiagnosticConsumer
	{
	public:
		// DiagnosticConsumer interface.
		void HandleDiagnostic(const DiagnosticsEngine::Level level, const Diagnostic& info) override
		{
			DiagnosticConsumer::HandleDiagnostic(level, info);
			llvm::SmallString<256> message;
			info.FormatDiagnostic(message);
			Object entry{{"severity", static_cast<int>(level)}, {"message", message.str().str()}};
			if (info.hasSourceManager() && info.getLocation().isValid())
			{
				const auto& manager = info.getSourceManager();
				entry["location"] = location(manager, manager.getExpansionLoc(info.getLocation()), 0);
			}
			entries.push_back(std::move(entry));
		}
		// End of DiagnosticConsumer interface.

	public:
		// Messages in compiler order.
		Array entries;
	};

	/**
	 * Keep AST pointers inside this invocation. The array index is the local declaration ID.
	 */
	class Graph final : public RecursiveASTVisitor<Graph>
	{
	public:
		// Constructor.
		explicit Graph(const ASTContext& context)
			: manager(context.getSourceManager())
			, language(context.getLangOpts())
		{
		}

		// Restore the enclosing function after traversing nested declarations.
		bool TraverseDecl(Decl* declaration)
		{
			const auto previous = caller;
			if (const auto* function = llvm::dyn_cast_or_null<FunctionDecl>(declaration))
			{
				caller = function;
				if (manager.isWrittenInMainFile(manager.getExpansionLoc(function->getLocation())))
				{
					record(function);
				}
			}

			const bool completed = RecursiveASTVisitor<Graph>::TraverseDecl(declaration);
			caller = previous;
			return completed;
		}

		// Limit call sites to the requested file. Import referenced header declarations on demand.
		bool VisitCallExpr(const CallExpr* call)
		{
			const auto position = call->getExprLoc();
			if (!manager.isWrittenInMainFile(manager.getExpansionLoc(position)))
			{
				return true;
			}

			const auto* callee = call->getDirectCallee();
			const auto* method = llvm::dyn_cast_or_null<CXXMethodDecl>(callee);
			Object edge{{"location", evidence(position)}, {"virtual", method && method->isVirtual()}};
			if (caller)
			{
				edge["caller"] = record(caller);
			}

			if (callee && callee->getLocation().isValid())
			{
				edge["target"] = record(callee);
			}
			calls.push_back(std::move(edge));
			return true;
		}

	public:
		// Functions in insertion order.
		Array functions;

		// Syntactic call sites with optional direct targets.
		Array calls;

	private:
		// Capture expansion and spelling separately for macro diagnostics.
		Object evidence(const SourceLocation position) const
		{
			const auto expansion = manager.getExpansionLoc(position);
			auto result = location(manager, expansion, Lexer::MeasureTokenLength(expansion, manager, language));
			if (position.isMacroID())
			{
				const auto spelling = manager.getSpellingLoc(position);
				result["spelling"] = location(manager, spelling, Lexer::MeasureTokenLength(spelling, manager, language));
			}
			return result;
		}

		// Preserve redeclaration locations, including the definition when available.
		unsigned record(const FunctionDecl* function)
		{
			const auto [iterator, inserted] = identifiers.try_emplace(function, unsigned(functions.size()));
			if (inserted)
			{
				const auto type = function->getType();
				Object symbol{
					{"name", function->getQualifiedNameAsString()},
					{"type", type.getAsString()},
					{"canonical", type.getCanonicalType().getAsString()},
					{"location", evidence(function->getLocation())}
				};
				if (const auto* definition = function->getDefinition())
				{
					symbol["definition"] = evidence(definition->getLocation());
				}
				functions.push_back(std::move(symbol));
			}
			return iterator->second;
		}

	private:
		// All references expire before the AST.
		const SourceManager& manager;

		// Language settings determine token lengths.
		const LangOptions& language;

		// Null for global initializers.
		const FunctionDecl* caller = nullptr;

		// Local identity never crosses translation units.
		llvm::DenseMap<const FunctionDecl*, unsigned> identifiers;
	};
}

rust::String analyze(const rust::Str path, const rust::Str source, const rust::Slice<const rust::String> arguments)
{
	std::vector<std::string> options;
	for (const auto& argument : arguments)
	{
		options.emplace_back(argument.data(), argument.size());
	}

	Diagnostics diagnostics;
	const auto unit = tooling::buildASTFromCodeWithArgs(
		llvm::StringRef(source.data(), source.size()),
		options,
		llvm::StringRef(path.data(), path.size()),
		"clang-tool",
		std::make_shared<PCHContainerOperations>(),
		tooling::getClangStripDependencyFileAdjuster(),
		{},
		&diagnostics
	);
	Object result{{"clang", getClangFullVersion()}};
	result["status"] = (!unit ? "failed" : (diagnostics.getNumErrors() ? "partial" : "complete"));
	if (unit)
	{
		const auto& manager = unit->getSourceManager();
		Array files;
		for (auto iterator = manager.fileinfo_begin(); iterator != manager.fileinfo_end(); ++iterator)
		{
			const auto file = manager.translateFile(iterator->first);
			if (file.isInvalid())
			{
				continue;
			}

			const auto buffer = manager.getBufferData(file);
			const auto digest = llvm::SHA256::hash(llvm::arrayRefFromStringRef(buffer));
			files.push_back(
				Object{{"path", iterator->first.getName().str()}, {"size", buffer.size()}, {"sha256", llvm::toHex(digest)}}
			);
		}
		result["files"] = std::move(files);
		Graph graph(unit->getASTContext());
		graph.TraverseDecl(unit->getASTContext().getTranslationUnitDecl());
		result["declarations"] = std::move(graph.functions);
		result["calls"] = std::move(graph.calls);
	}
	result["diagnostics"] = std::move(diagnostics.entries);
	std::string output;
	llvm::raw_string_ostream stream(output);
	stream << Value(std::move(result));
	return rust::String(output);
}
