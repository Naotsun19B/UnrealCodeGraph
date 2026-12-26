# CLI and MCP reference

Use `ucg --db PATH COMMAND`. The default database is `ucg.db` in the working
directory. Use absolute paths for long-running processes. Commands emit JSON on
stdout, with optional `--progress` events on stderr. Run `ucg COMMAND --help` for
the complete options. Replace uppercase arguments below with your own values.

## Manage the local index

| Command | Effect |
| --- | --- |
| `setup LABEL [INPUT] [--engine LABEL]` | Detect one project or plugin and index it |
| `index LABEL SOURCE [--engine LABEL]` | Refresh a file, tree, installation or descriptor |
| `discover [INPUT]` | Find descriptors, engine installations and generated responses |
| `list` | Show roots, shared engines and disk usage |
| `doctor LABEL` | Check freshness, coverage and environment |
| `watch LABEL [--interval SECONDS] [--once]` | Refresh every 30 seconds by default |
| `rebuild LABEL` | Force a fresh pass with stored ownership |
| `remove LABEL --confirm` | Remove the local snapshot |

`--cancel-file PATH` stops indexing at a checkpoint. A cancelled syntax transaction
rolls back. Batch analysis commits each successful unit separately. Cancellation
between units preserves completed results. Close other writers before maintenance.

## Query evidence

| Command | Evidence |
| --- | --- |
| `query LABEL NAME` | Declarations, calls and dependencies |
| `compare LEFT RIGHT NAME` | Changes and evidence on both sides |
| `inspect ITEM...` | One to twelve ordered JSON objects |
| `unit LABEL SOURCE CONFIGURATION` | Cached translation unit |
| `path LABEL SOURCE CONFIGURATION FROM TO` | Static call path inside one unit |
| `trace LABEL FROM TO` | Static path across analyzed sources |
| `explore LABEL MODE NAME` | Investigation by mode |

Use `explore old,new history Type::Method` for ordered version labels.
`related` finds syntax relationships including delegate operations.
`reflection` follows native naming conventions for reflected declarations.
`dependencies` lists module rules with limited literal Editor/Game guards.
Other C# expressions can remain unknown. `symbol`, `impact`, `flow` and
`overrides` use Clang evidence. Override candidates do not identify the actual
runtime receiver. Flow tracks supported static transfers and can miss aliases.
Use `--configuration` with semantic explore or trace to select a fingerprint.
A `#ID` is local to the corresponding report.

## Inspect a Blueprint

Run `ucg blueprint "Content/MyActor.uasset"` on a trusted uncooked standalone
editor package (UE4 version 522 and UE5 version 1004 or 1012–1018, little endian,
up to 256 MiB). No editor, project build or text export is needed.
`call_nodes` contains typed FunctionReference fields from K2Node_CallFunction
exports. `function_imports` are separate package dependencies. Inspect `skipped`
for unreadable nodes. Missing nodes cannot prove absence. Derived node types,
runtime execution, custom versions of the layout and cooked containers are
outside this reader's scope.

## Analyze trusted sources

Clang reports `indirect_candidates` for bounded immutable function-pointer
bindings, member pointers and conditional choices. These declaration IDs are
not static path edges. A separate `dispatch_target` records a virtual target
when Clang can devirtualize the receiver. Writes through fixed local pointers
can reach a reference parameter. Mutable pointers stop that traversal.
Reanalyze existing units to populate the new fields.

```powershell
ucg discover C:\Work\Game\Source\Game\Example.cpp --target UnrealEditor
ucg analyze game C:\Work\Game\Source\Game\Example.cpp --auto --engine-root C:\UE_5.9
ucg analyze-project game --target UnrealEditor --build-config Development --plan
ucg analyze-project game --target UnrealEditor --build-config Development --limit 2
ucg analyze-project game --target UnrealEditor --build-config Development --share-pch
ucg watch game --analyze --target UnrealEditor --build-config Development --once
```

`--share-pch` on project analysis or watch opts into sharing the first UBT
forced include across units with identical arguments in one batch. The embedded
Clang creates its own temporary prefix. It does not load an MSVC PCH. Recorded
inputs are checked again before reuse. The batch reports `built`, `reused`,
`cached`, `no_forced_include` or `fallback` in `pch`. If prefix preparation
or validation fails, the unit is parsed with the original textual includes.
Small batches can cost more than they save. Use ordinary analysis for headers
whose behavior depends on the main file, time or other volatile context.

Use `--engine-root` or `UCG_ENGINE_ROOT` to select the installation. Automatic
selection checks direct sources and generated unity members. For one source,
`--response FILE` can narrow `--auto` or translate a trusted MSVC response with an
explicit engine root. Append trusted Clang options after `--`. The configuration
fingerprint depends on the working directory, options and any unity wrapper.

Project analysis looks for indexed .cpp files with matching .cpp.obj.rsp inputs.
Review each status, including missing, ambiguous, skipped, partial and failed.
A successful command can include unsuccessful members. The limit counts selected
members in path order, including cache hits. Omit it for a full pass. A cache hit
requires a complete unit and matching hashes of recorded inputs. Rebuild after
changes to the include search environment, especially newly introduced files.

## Check reflected declarations

Use `ucg check-reflection LABEL Type::Function PATH.gen.cpp` with one current
UFUNCTION declaration and the corresponding generated file under MODULE/UHT.
The report includes registration, definition, header and link candidate lines.
Check the module and include path before relying on generated evidence. Regenerate
with your normal build if artifacts may be stale.

Optional `--blueprint-text PATH` checks UTF-8 exported node text for explicit
FunctionReference lines naming the same script module, class and member. Binary
assets, self references, dynamic bindings and runtime targets remain unverified.
The command reads existing files and does not invoke the editor or UHT.

## Check Windows DLL imports

Run `ucg check-imports Consumer.dll Provider.dll` on trusted x64 build outputs.
Keep the original provider filename. This compares named imports, including
delay imports, with its export table without executing either image. Inspect
`missing`, `same_machine`, `forwarded` and `ordinals`. A missing direct dependency
is reported separately. Forwarded exports and ordinal-only references remain
unverified. Matching names cannot establish ABI, runtime loading or link success.

## MCP over stdio

`mcp-config` prints client settings. `mcp` serves newline-delimited JSON-RPC
(protocol 2025-06-18). Use `mcp --inspect-only --brief` for investigations or
`mcp-config --brief` to generate that configuration. No MCP tool launches Clang.

The tools `query`, `compare`, `explore`, `trace`, `unit` and `path` use the lowercase
argument names in the table. For `inspect`, pass a single arguments object.

```json
{"items":[{"label":"game","name":"Actor::Run"},{"label":"game","name":"Run","calls":true},{"label":"old","against":"new","name":"Actor::Run"}]}
```

Use either `calls` or `against` per item. Calls match spelling only.
File indexes start at zero. Prepend `file_root` when present to each path in
`files`. Brief results can include a compact signature or hash-checked source.
Keep the fallback, staleness, recovery and ambiguity indicators when summarizing.
If the included source is insufficient, read the relevant file locally.

## Version and database policy

The CLI version follows Cargo.toml. During 0.x, minor releases may change JSON and
storage. SQLite caches carry application ID 0x55434731 and storage version 1.
Recognized unversioned caches receive the marker on refresh. Unknown versions
are rejected. Treat indexes as disposable caches. Keep the previous binary and database
together until the replacement passes `doctor` and representative queries. For
an upgrade, stop watchers and MCP servers, create a new database, index engine
labels before dependent projects, repeat semantic analysis and update client settings.
Never run different versions against the same database. Downgrade using the previous
pair. No cross-version migration or rollback of an in-place upgrade is guaranteed.
