#include "analyze.h"
#include <clang/AST/RecursiveASTVisitor.h>
#include <clang/AST/DeclTemplate.h>
#include <clang/AST/Attr.h>
#include <clang/Basic/Version.h>
#include <clang/Frontend/ASTUnit.h>
#include <clang/Frontend/CompilerInstance.h>
#include <clang/Frontend/FrontendActions.h>
#include <clang/Index/USRGeneration.h>
#include <clang/Lex/Lexer.h>
#include <clang/Lex/Preprocessor.h>
#include <clang/Tooling/Tooling.h>
#include <llvm/Support/JSON.h>
#include <llvm/Support/SHA256.h>
#include <llvm/ADT/StringExtras.h>
#include <llvm/Object/COFF.h>
#include <set>
#include <stdexcept>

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
		Graph(const ASTContext& context, const FileID selected)
			: manager(context.getSourceManager())
			, language(context.getLangOpts())
			, selectedFile(selected)
		{
		}

		// Restore the enclosing function after traversing nested declarations.
		bool TraverseDecl(Decl* declaration)
		{
			// Prefix declarations cannot own sites in the current translation unit.
			if (declaration && declaration->isFromASTFile())
			{
				return true;
			}

			const auto previous = caller;
			if (const auto* function = llvm::dyn_cast_or_null<FunctionDecl>(declaration))
			{
				caller = function;
				if (selected(function->getLocation()))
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
			if (!selected(position))
			{
				return true;
			}

			const auto* callee = call->getDirectCallee();
			const auto* method = llvm::dyn_cast_or_null<CXXMethodDecl>(callee);
			const auto* member = llvm::dyn_cast<MemberExpr>(call->getCallee()->IgnoreParenImpCasts());
			const bool mayDispatch = method && method->isVirtual() && !isFinal(method) &&
				!isFinal(method->getParent()) && (!member || member->performsVirtualDispatch(language));
			Object edge{
				{"location", evidence(position)},
				{"virtual", method && method->isVirtual()},
				{"may_dispatch", mayDispatch}
			};
			if (caller)
			{
				edge["caller"] = record(caller);
			}

			if (callee && callee->getLocation().isValid())
			{
				edge["target"] = record(callee);
				if (mayDispatch && member && !member->getBase()->isTypeDependent())
				{
					if (const auto* fixed = method->getDevirtualizedMethod(member->getBase(), false))
					{
						edge["dispatch_target"] = record(fixed);
						edge["may_dispatch"] = false;
					}
				}
				Array arguments;
				for (const auto* argument : call->arguments())
				{
					arguments.push_back(origin(argument));
				}
				edge["arguments"] = std::move(arguments);
			}
			else if (!callee && !call->isTypeDependent())
			{
				Array candidates;
				llvm::SmallPtrSet<const Expr*, 8> seen;
				collectTargets(call->getCallee(), seen, candidates);
				if (!candidates.empty())
				{
					edge["indirect_candidates"] = std::move(candidates);
				}
			}
			calls.push_back(std::move(edge));
			return true;
		}

		// Retain direct returns without inferring control flow.
		bool VisitReturnStmt(const ReturnStmt* statement)
		{
			if (statement->getRetValue())
			{
				transfer(statement->getReturnLoc(), statement->getRetValue(), "return");
			}
			return true;
		}

		// A write through a reference may reach the original argument.
		bool VisitBinaryOperator(const BinaryOperator* operation)
		{
			if (operation->getOpcode() == BO_Assign)
			{
				const auto* parameter = formal(operation->getLHS());
				if (parameter && parameter->getType()->isLValueReferenceType())
				{
					transfer(operation->getOperatorLoc(), operation->getRHS(), parameter->getFunctionScopeIndex());
				}
			}
			return true;
		}

	public:
		// Functions in insertion order.
		Array functions;

		// Syntactic call sites with optional direct targets.
		Array calls;

		// Direct assignments and returns, including unresolved expressions.
		Array transfers;

	private:
		// Compare attribute tags directly so static builds do not require imported RTTI helpers.
		static bool isFinal(const Decl* declaration)
		{
			for (const auto* attribute : declaration->attrs())
			{
				if (attribute->getKind() == attr::Final)
				{
					return true;
				}
			}
			return false;
		}

		// A unity wrapper establishes the preprocessor context but does not own the requested calls.
		bool selected(const SourceLocation position) const
		{
			return manager.getFileID(manager.getExpansionLoc(position)) == selectedFile;
		}

		// Follow immutable local bindings and alternatives without claiming a runtime choice.
		void collectTargets(const Expr* expression, llvm::SmallPtrSetImpl<const Expr*>& seen, Array& targets)
		{
			const auto* current = expression->IgnoreParenImpCasts();
			if (seen.size() >= 64 || !seen.insert(current).second)
			{
				return;
			}

			if (const auto* use = llvm::dyn_cast<DeclRefExpr>(current))
			{
				if (const auto* function = llvm::dyn_cast<FunctionDecl>(use->getDecl()))
				{
					if (function->getLocation().isValid())
					{
						targets.push_back(record(function));
					}
				}
				else if (const auto* variable = llvm::dyn_cast<VarDecl>(use->getDecl()))
				{
					const auto type = variable->getType();
					if (
						variable->getDeclContext() == caller && variable->hasLocalStorage() && variable->hasInit() &&
						!llvm::isa<ParmVarDecl>(variable) && !type.isVolatileQualified() &&
						(type.isConstQualified() || type->isLValueReferenceType())
					)
					{
						collectTargets(variable->getInit(), seen, targets);
					}
				}
			}
			else if (const auto* subscript = llvm::dyn_cast<ArraySubscriptExpr>(current))
			{
				// Only a fixed local table has a stable initializer. A variable index leaves all slots possible.
				const auto* base = llvm::dyn_cast<DeclRefExpr>(subscript->getBase()->IgnoreParenImpCasts());
				const auto* table = base ? llvm::dyn_cast<VarDecl>(base->getDecl()) : nullptr;
				if (!table || table->getDeclContext() != caller || !table->hasInit() ||
					!table->getType()->isArrayType() || !subscript->getType().isConstQualified() ||
					subscript->getType().isVolatileQualified())
				{
					return;
				}

				const auto* entries = llvm::dyn_cast<InitListExpr>(table->getInit()->IgnoreParenImpCasts());
				if (!entries || entries->getNumInits() > 64)
				{
					return;
				}

				const auto* index = llvm::dyn_cast<IntegerLiteral>(subscript->getIdx()->IgnoreParenImpCasts());
				for (unsigned slot = 0; slot < entries->getNumInits(); ++slot)
				{
					if (!index || index->getValue() == slot)
					{
						collectTargets(entries->getInit(slot), seen, targets);
					}
				}
			}
			else if (const auto* choice = llvm::dyn_cast<ConditionalOperator>(current))
			{
				collectTargets(choice->getTrueExpr(), seen, targets);
				collectTargets(choice->getFalseExpr(), seen, targets);
			}
			else if (const auto* unary = llvm::dyn_cast<UnaryOperator>(current))
			{
				if (unary->getOpcode() == UO_AddrOf || unary->getOpcode() == UO_Deref)
				{
					collectTargets(unary->getSubExpr(), seen, targets);
				}
			}
			else if (const auto* binary = llvm::dyn_cast<BinaryOperator>(current))
			{
				if (binary->getOpcode() == BO_PtrMemD || binary->getOpcode() == BO_PtrMemI)
				{
					collectTargets(binary->getRHS(), seen, targets);
				}
			}
		}

		// Balance built-in dereferences with addresses through non-reassignable pointers.
		const ParmVarDecl* formal(const Expr* expression) const
		{
			llvm::SmallPtrSet<const VarDecl*, 8> visited;
			const auto* current = expression->IgnoreParenImpCasts();
			unsigned depth = 0;
			while (current)
			{
				if (const auto* cast = llvm::dyn_cast<ImplicitCastExpr>(current))
				{
					if (!depth || cast->getCastKind() != CK_LValueToRValue)
					{
						break;
					}
					current = cast->getSubExpr()->IgnoreParens();
					continue;
				}

				if (const auto* unary = llvm::dyn_cast<UnaryOperator>(current))
				{
					if (unary->getOpcode() == UO_Deref)
					{
						++depth;
					}
					else if (depth && unary->getOpcode() == UO_AddrOf)
					{
						--depth;
					}
					else
					{
						break;
					}
					current = unary->getSubExpr()->IgnoreParens();
					continue;
				}

				const auto* reference = llvm::dyn_cast<DeclRefExpr>(current);
				if (!reference)
				{
					break;
				}
				const auto* variable = llvm::dyn_cast<VarDecl>(reference->getDecl());
				if (!variable || variable->getDeclContext() != caller || !visited.insert(variable).second)
				{
					break;
				}

				if (const auto* parameter = llvm::dyn_cast<ParmVarDecl>(variable))
				{
					return depth == 0 ? parameter : nullptr;
				}

				const auto type = variable->getType();
				const bool fixedPointer = depth && type->isPointerType() && type.isConstQualified() &&
					!type.isVolatileQualified();
				if (
					!variable->hasLocalStorage() || !variable->hasInit() ||
					(!type->isLValueReferenceType() && !fixedPointer)
				)
				{
					break;
				}
				current = variable->getInit()->IgnoreParens();
			}
			return nullptr;
		}

		// Follow immutable scalar copies inside this function, excluding pointers and references.
		Object origin(const Expr* expression)
		{
			const auto* current = expression->IgnoreParenImpCasts();
			Array copies;
			llvm::SmallPtrSet<const VarDecl*, 8> visited;
			while (const auto* use = llvm::dyn_cast<DeclRefExpr>(current))
			{
				const auto* local = llvm::dyn_cast<VarDecl>(use->getDecl());
				if (
					!local || !local->hasLocalStorage() || !local->hasInit() ||
					local->getDeclContext() != caller || llvm::isa<ParmVarDecl>(local) ||
					!local->getType().isConstQualified() || local->getType().isVolatileQualified() ||
					!local->getType()->isArithmeticType() || !visited.insert(local).second
				)
				{
					break;
				}
				copies.push_back(evidence(local->getLocation()));
				current = local->getInit()->IgnoreParenImpCasts();
			}

			if (const auto* parameter = formal(current))
			{
				return Object{
					{"parameter", parameter->getFunctionScopeIndex()},
					{"reference", copies.empty() && parameter->getType()->isLValueReferenceType()},
					{"copies", std::move(copies)}
				};
			}

			if (const auto* nested = llvm::dyn_cast<CallExpr>(current))
			{
				return Object{{"call", evidence(nested->getExprLoc())}, {"copies", std::move(copies)}};
			}
			return Object{{"unresolved", true}};
		}

		// Record evidence only within the requested translation unit.
		void transfer(const SourceLocation position, const Expr* expression, llvm::json::Value destination)
		{
			if (caller && selected(position))
			{
				transfers.push_back(Object{
					{"caller", record(caller)},
					{"location", evidence(position)},
					{"from", origin(expression)},
					{"to", std::move(destination)}
				});
			}
		}

		// Capture expansion and spelling separately for macro diagnostics.
		Object evidence(const SourceLocation position) const
		{
			const auto expansion = manager.getExpansionLoc(position);
			auto result = location(manager, expansion, Lexer::MeasureTokenLength(expansion, manager, language));
			if (position.isMacroID())
			{
				const auto spelling = manager.getSpellingLoc(position);
				// Token pasting uses a compiler scratch buffer. Its offsets depend on PCH
				// layout and cannot be used to navigate to a file.
				if (manager.isWrittenInScratchSpace(spelling))
				{
					result["spelling"] = Object{{"path", ""}, {"generated", true}};
				}
				else
				{
					const auto length = Lexer::MeasureTokenLength(spelling, manager, language);
					result["spelling"] = location(manager, spelling, length);
				}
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
				llvm::SmallString<128> identity;
				if (!index::generateUSRForDecl(function, identity))
				{
					symbol["usr"] = identity.str().str();
					symbol["external"] = function->isExternallyVisible();
				}

				for (const auto* attribute : function->attrs())
				{
					if (attribute->getKind() == attr::DLLExport)
					{
						symbol["dll_export"] = true;
					}
					else if (attribute->getKind() == attr::DLLImport)
					{
						symbol["dll_import"] = true;
					}
				}
				if (const auto* primary = function->getPrimaryTemplate())
				{
					symbol["template_origin"] = evidence(primary->getLocation());
					symbol["pattern"] = primary->getTemplatedDecl()->getType().getAsString();
					symbol["deduced_return"] = function->getReturnType().getCanonicalType().getAsString();
					if (const auto* specialization = function->getTemplateSpecializationArgs())
					{
						Array parameters;
						for (const auto& argument : specialization->asArray())
						{
							std::string spelling;
							llvm::raw_string_ostream output(spelling);
							argument.print(function->getASTContext().getPrintingPolicy(), output, true);
							parameters.push_back(spelling);
						}
						symbol["template_arguments"] = std::move(parameters);
					}
				}

				if (const auto* method = llvm::dyn_cast<CXXMethodDecl>(function))
				{
					Array overrides;
					Array baseIdentities;
					for (const auto* base : method->overridden_methods())
					{
						overrides.push_back(base->getQualifiedNameAsString());
						llvm::SmallString<128> baseIdentity;
						if (base->isExternallyVisible() && !index::generateUSRForDecl(base, baseIdentity))
						{
							baseIdentities.push_back(baseIdentity.str().str());
						}
					}
					symbol["base_usrs"] = std::move(baseIdentities);
					symbol["overrides"] = std::move(overrides);
				}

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

		// Only collect sites expanded inside this source.
		const FileID selectedFile;

		// Null for global initializers.
		const FunctionDecl* caller = nullptr;

		// Local identity never crosses translation units.
		llvm::DenseMap<const FunctionDecl*, unsigned> identifiers;
	};

	// Hash input buffers while their compiler instance is still alive.
	Array inputFiles(const SourceManager& manager)
	{
		Array files;
		// Translating file IDs can deserialize more entries and invalidate FileInfos iterators.
		// Local source buffers exclude imported entries already hashed by the prefix producer.
		llvm::SmallPtrSet<const SrcMgr::ContentCache*, 32> seen;
		for (unsigned index = 1; index < manager.local_sloc_entry_size(); ++index)
		{
			const auto& entry = manager.getLocalSLocEntry(index);
			if (!entry.isFile())
			{
				continue;
			}

			const auto& cache = entry.getFile().getContentCache();
			if (!cache.OrigEntry || !seen.insert(&cache).second)
			{
				continue;
			}

			const auto buffer = manager.getBufferData(manager.getFileID(SourceLocation::getFromRawEncoding(entry.getOffset())));
			const auto path = cache.OrigEntry->getName().str();
			const auto digest = llvm::SHA256::hash(llvm::arrayRefFromStringRef(buffer));
			files.push_back(
				Object{{"path", path}, {"size", buffer.size()}, {"sha256", llvm::toHex(digest)}}
			);
		}
		return files;
	}

	/**
	 * Capture transitive prefix dependencies before releasing the preprocessor.
	 */
	class PrefixAction final : public GeneratePCHAction
	{
	public:
		// Constructor.
		explicit PrefixAction(Array& output)
			: files(output)
		{
		}

		// GeneratePCHAction interface.
		void EndSourceFileAction() override
		{
			files = inputFiles(getCompilerInstance().getSourceManager());
			GeneratePCHAction::EndSourceFileAction();
		}
		// End of GeneratePCHAction interface.

	private:
		// Owned by the synchronous caller.
		Array& files;
	};
}

rust::String precompile(
	const rust::Str header,
	const rust::Str output,
	const rust::Slice<const rust::String> arguments
)
{
	std::vector<std::string> options{"clang-tool"};
	for (const auto& argument : arguments)
	{
		options.emplace_back(argument.data(), argument.size());
	}
	options.emplace_back("-x");
	options.emplace_back("c++-header");
	options.emplace_back("-o");
	options.emplace_back(output.data(), output.size());
	options.emplace_back(header.data(), header.size());
	Array files;
	Diagnostics diagnostics;
	auto manager = llvm::makeIntrusiveRefCnt<FileManager>(FileSystemOptions());
	tooling::ToolInvocation invocation(std::move(options), std::make_unique<PrefixAction>(files), manager.get());
	invocation.setDiagnosticConsumer(&diagnostics);
	const bool success = invocation.run() && !diagnostics.getNumErrors() && !files.empty();
	Object result{{"success", success}, {"files", std::move(files)}, {"diagnostics", std::move(diagnostics.entries)}};
	std::string encoded;
	llvm::raw_string_ostream stream(encoded);
	stream << Value(std::move(result));
	return rust::String(encoded);
}

// Compare loader names exactly. Ordinals and forwarded symbols require separate verification.
rust::String checkImports(
	const rust::Slice<const uint8_t> consumer,
	const rust::Slice<const uint8_t> provider,
	const rust::Str module
)
{
	using namespace llvm::json;
	const auto parse = [](const rust::Slice<const uint8_t> bytes)
	{
		const llvm::StringRef data(reinterpret_cast<const char*>(bytes.data()), bytes.size());
		return llvm::object::COFFObjectFile::create(llvm::MemoryBufferRef(data, "image"));
	};
	auto importing = parse(consumer);
	if (!importing)
	{
		throw std::runtime_error(llvm::toString(importing.takeError()));
	}

	auto exporting = parse(provider);
	if (!exporting)
	{
		throw std::runtime_error(llvm::toString(exporting.takeError()));
	}

	if (!(*importing)->getPE32PlusHeader() || !(*exporting)->getPE32PlusHeader())
	{
		throw std::runtime_error("Expected two PE32+ images");
	}

	const auto check = [](llvm::Error error)
	{
		if (error)
		{
			throw std::runtime_error(llvm::toString(std::move(error)));
		}
	};
	std::set<std::string> required;
	unsigned ordinals = 0;
	const auto collect = [&](const auto& entries)
	{
		for (const auto& entry : entries)
		{
			llvm::StringRef library;
			check(entry.getName(library));
			if (!library.equals_insensitive(llvm::StringRef(module.data(), module.size())))
			{
				continue;
			}

			for (const auto& symbol : entry.imported_symbols())
			{
				bool byOrdinal = false;
				check(symbol.isOrdinal(byOrdinal));
				if (byOrdinal)
				{
					++ordinals;
					continue;
				}
				llvm::StringRef name;
				check(symbol.getSymbolName(name));
				required.insert(name.str());
			}
		}
	};
	collect((*importing)->import_directories());
	collect((*importing)->delay_import_directories());
	const auto count = required.size();
	Array forwarded;
	for (const auto& entry : (*exporting)->export_directories())
	{
		if (required.empty())
		{
			break;
		}

		uint32_t address = 0;
		check(entry.getExportRVA(address));
		if (address == 0)
		{
			continue;
		}

		llvm::StringRef name;
		check(entry.getSymbolName(name));
		if (required.erase(name.str()) != 0)
		{
			bool redirected = false;
			check(entry.isForwarder(redirected));
			if (redirected)
			{
				forwarded.push_back(name.str());
			}
		}
	}

	Array missing;
	for (const auto& name : required)
	{
		missing.push_back(name);
	}

	Object report{
		{"same_machine", (*importing)->getMachine() == (*exporting)->getMachine()},
		{"named_imports", count},
		{"ordinals", ordinals},
		{"missing", std::move(missing)},
		{"forwarded", std::move(forwarded)}
	};
	std::string output;
	llvm::raw_string_ostream stream(output);
	stream << Value(std::move(report));
	return rust::String(output);
}

namespace
{
	/**
	 * Retain only the requested file excerpt, never whole included headers.
	 */
	class ExpansionAction final : public clang::PreprocessorFrontendAction
	{
	public:
		// Constructor.
		ExpansionAction(llvm::json::Array& output, const unsigned first, const unsigned last, llvm::StringRef focus)
			: Output(output)
			, First(first)
			, Last(last)
			, Focus(focus)
		{
		}

	private:
		// PreprocessorFrontendAction interface.
		void ExecuteAction() override
		{
			auto& processor = getCompilerInstance().getPreprocessor();
			const auto& manager = processor.getSourceManager();
			const auto member = manager.getFileManager().getOptionalFileRef(Focus);
			if (!Focus.empty() && !member)
			{
				return;
			}

			processor.EnterMainSourceFile();
			clang::Token token;
			unsigned previous = 0;
			std::string text;
			for (;;)
			{
				processor.Lex(token);
				if (token.is(clang::tok::eof))
				{
					break;
				}

				const auto position = manager.getExpansionLoc(token.getLocation());
				const auto file = manager.getFileID(position);
				if (Focus.empty() ? file != manager.getMainFileID() : manager.getFileEntryRefForID(file) != member)
				{
					continue;
				}

				const auto line = manager.getSpellingLineNumber(position);
				if (line > Last)
				{
					break;
				}

				if (line < First)
				{
					continue;
				}

				if (line != previous && previous != 0)
				{
					Output.push_back(llvm::json::Object{{"line", previous}, {"text", text}});
					text.clear();
				}
				previous = line;
				if (!text.empty())
				{
					text += ' ';
				}
				text += processor.getSpelling(token);
			}
			if (previous != 0)
			{
				Output.push_back(llvm::json::Object{{"line", previous}, {"text", text}});
			}
		}
		// End of PreprocessorFrontendAction interface.

	private:
		// Borrowed for this invocation only.
		llvm::json::Array& Output;

		// Inclusive source range.
		const unsigned First;

		// Last source line to emit.
		const unsigned Last;

		// Empty for standalone sources. Unity members use file identity across path spellings.
		const llvm::StringRef Focus;
	};
}

rust::String expandLines(
	const rust::Str path,
	const rust::Str source,
	const rust::Slice<const rust::String> arguments,
	const uint32_t first,
	const uint32_t last,
	const rust::Str focus
)
{
	std::vector<std::string> options{"-xc++"};
	for (const auto& argument : arguments)
	{
		options.emplace_back(argument.data(), argument.size());
	}

	llvm::json::Array lines;
	const bool success = clang::tooling::runToolOnCodeWithArgs(
		std::make_unique<ExpansionAction>(lines, first, last, llvm::StringRef(focus.data(), focus.size())),
		llvm::StringRef(source.data(), source.size()),
		options,
		llvm::StringRef(path.data(), path.size())
	);
	std::string encoded;
	llvm::raw_string_ostream stream(encoded);
	stream << llvm::json::Value(llvm::json::Object{{"success", success}, {"lines", std::move(lines)}});
	return rust::String(encoded);
}

rust::String analyze(
	const rust::Str path,
	const rust::Str source,
	const rust::Slice<const rust::String> arguments,
	const rust::Str focus
)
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
		result["files"] = inputFiles(manager);
		auto selectedFile = manager.getMainFileID();
		if (!focus.empty())
		{
			const auto name = llvm::StringRef(focus.data(), focus.size());
			const auto entry = manager.getFileManager().getOptionalFileRef(name);
			selectedFile = entry ? manager.translateFile(*entry) : FileID();
		}

		Graph graph(unit->getASTContext(), selectedFile);
		if (selectedFile.isValid())
		{
			graph.TraverseDecl(unit->getASTContext().getTranslationUnitDecl());
		}
		else
		{
			result["status"] = "failed";
			result["reason"] = "requested source not included in translation unit";
		}
		result["declarations"] = std::move(graph.functions);
		result["calls"] = std::move(graph.calls);
		result["transfers"] = std::move(graph.transfers);
	}
	result["diagnostics"] = std::move(diagnostics.entries);
	std::string output;
	llvm::raw_string_ostream stream(output);
	stream << Value(std::move(result));
	return rust::String(output);
}
