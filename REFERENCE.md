# CLI and MCP reference

[Getting started](README.md) · **English** · [日本語](REFERENCE_JP.md)

In the tables below, `ucg` is shorthand for `.\bin\ucg.exe`. Run PowerShell from the
extracted folder. The examples share a single database between the GUI and CLI; index the
[sample](README.md) first, or point `$db` to an existing database.

```powershell
$ucg = (Resolve-Path .\bin\ucg.exe).Path
$db = "$env:USERPROFILE\.unrealcodegraph\workspace.db"
& $ucg --db $db list
```

The general form is `ucg --db PATH COMMAND`. When `--db` is omitted, the CLI defaults to
`ucg.db` in the current working directory. Always pass absolute paths for long-running
processes. Commands emit JSON on stdout, with optional `--progress` events on stderr.
Run `ucg COMMAND --help` for the full set of options, and replace uppercase placeholders
below with your own values.

## Manage the local index

| Command | Effect |
| --- | --- |
| `setup LABEL [INPUT] [--engine LABEL]` | Detect a project or plugin and index it |
| `index LABEL SOURCE [--engine LABEL]` | Index or refresh a file, folder, engine installation, or descriptor |
| `discover [INPUT]` | Locate descriptors, engine installations, and generated response files |
| `list` | Show registered roots, shared engines, and disk usage |
| `doctor LABEL` | Check freshness, analysis coverage, and local environment |
| `watch LABEL [--interval SECONDS] [--once]` | Refresh automatically (every 30 seconds by default) |
| `rebuild LABEL` | Force a fresh pass using stored ownership |
| `remove LABEL --confirm` | Delete the local index snapshot |

To cancel a long operation cleanly, pass `--cancel-file PATH` and create that file to stop at
the next checkpoint. A cancelled syntax indexing transaction rolls back completely. Batch
analysis commits each completed translation unit individually, so cancelling between units
preserves finished results. Stop other writers before running maintenance commands.

## Query evidence

| Command | Evidence |
| --- | --- |
| `query LABEL NAME` | Declarations, calls, and dependencies |
| `compare LEFT RIGHT NAME` | Differences and supporting evidence on both sides |
| `inspect ITEM...` | One to twelve JSON objects inspected in order |
| `unit LABEL SOURCE CONFIGURATION` | Cached translation unit analysis |
| `path LABEL SOURCE CONFIGURATION FROM TO` | Static call path within a single unit |
| `trace LABEL FROM TO` | Static call path across analyzed sources |
| `explore LABEL MODE NAME` | Mode-specific investigation |

Use `explore old,new history Type::Method` to inspect ordered version labels.
`related` finds syntax-level relationships such as delegate operations, `reflection` follows
native naming conventions for reflected declarations, and `dependencies` lists module rules
with basic literal `Editor`/`Game` guards (arbitrary C# expressions may remain unknown).

`symbol`, `impact`, `flow`, and `overrides` rely on Clang evidence. Override candidates alone
do not identify the actual runtime receiver, and `flow` tracks supported static value transfers
so it may miss aliases. Pass `--configuration` with semantic `explore` or `trace` queries to
select a specific configuration fingerprint. Each `#ID` is local to its report. For `unit` and
`path`, pass the exact `source` and `configuration` values returned by `analyze`, preserving
the original path casing and spelling even on Windows.

## Freeze and compare indexes

Available in development builds after v0.2.0. In **Manage**, freeze the baseline before
editing. Refresh the original label and use **Compare** with the frozen label on the left.
Search for the qualified symbol to see both call graphs side by side.

```powershell
& $ucg --db $db freeze game game@before
# After editing the source
& $ucg --db $db rebuild game
& $ucg --db $db compare game@before game Run
```

A snapshot copies index rows in the same database. Changed source files cannot supply old
excerpts. Budget space for the linked engine too, copied as `game@before@engine`. Remove
the project snapshot before its engine snapshot. Refresh, watch and analysis reject frozen
labels. Avoid writes with older binaries that do not recognize snapshots.

The `graph_diff` field is also available via CLI `graph-diff` and the read-only MCP tool
`graph_diff` with `left`, `right`, `name` in the full tool set. Groups for `symbol`, `callers`,
`callees` and `related` separate additions, names not found on the right, common entries
and same-name candidates. Counts cover distinct direct neighbors across the overload set.
Spelling alone cannot establish runtime dispatch or API removal. In particular, a member
call with an unknown receiver type stays in the candidate group unless another site
provides stronger evidence for that caller.

Each side shows the analysis mode available for the symbol and whether syntax fallback or
sampling limits apply. Declaration and incoming site lookups sample up to 256 results each.
Check `truncated`, `mode_mismatch` and `path_changed` before drawing conclusions.

The two graphs share one row order. A dashed gap marks a neighbor that has no counterpart
in that row. `+` is an addition, `−` a name not found on the right, and `?` a same-name
candidate; candidates placed in the same row are not a confirmed pair. For types, bases are
on the left and derived types on the right. Select a neighbor to compare that symbol, or
clear **Show common neighbors** to focus on changes. Each column draws up to 60 rows.
**Change list** below the graphs keeps every entry with its counts.

## Inspect a Blueprint

Run `ucg blueprint "Content/MyActor.uasset"` on a trusted, uncooked, standalone editor package
(UE4 version 522, or UE5 version 1004 or 1012–1018; little endian; up to 256 MiB). No editor,
project build, or text export is required.

`call_nodes` contains typed `FunctionReference` fields extracted from `K2Node_CallFunction`,
`CallParentFunction`, `CallArrayFunction`, `CallFunctionOnMember`, `Message`, and
`PromotableOperator` nodes (see `node_class` for the serialized class). `function_imports`
lists separate package dependencies, and `skipped` records any unreadable nodes. Missing nodes
cannot prove absence. Other derived node types, runtime execution, custom serialization layouts,
and cooked containers are outside the scope of this reader.

Call matches in the browser and MCP include a `resolution` field: `static` indicates a unique,
up-to-date Clang target for the call site; `candidate` indicates a name match or a virtual call
with a known static type; and `unresolved` indicates a call that requires manual source review.
Reanalyze after changing build settings. Runtime dispatch is not guaranteed.

## Analyze trusted sources

Clang reports `indirect_candidates` for bounded immutable function-pointer bindings, member
pointers, and conditional choices; these declaration IDs are not treated as static path edges.
A separate `dispatch_target` field records a virtual target when Clang can devirtualize the
receiver. Writes through fixed local pointers can be tracked back to a reference parameter,
while mutable pointers stop traversal. Reanalyze existing units to populate these fields.

```powershell
& $ucg --db $db discover C:\Work\Game\Source\Game\Example.cpp --target UnrealEditor
& $ucg --db $db analyze game C:\Work\Game\Source\Game\Example.cpp --auto --engine-root C:\UE_5.9
& $ucg --db $db analyze-project game --target UnrealEditor --build-config Development --plan
& $ucg --db $db analyze-project game --target UnrealEditor --build-config Development --limit 2
& $ucg --db $db analyze-project game --target UnrealEditor --build-config Development --share-pch
& $ucg --db $db watch game --analyze --target UnrealEditor --build-config Development --once
```

Passing `--share-pch` to `analyze-project` or `watch --analyze` opts into sharing the first
UBT forced include across translation units with identical arguments within a single batch.
The embedded Clang builds its own temporary prefix rather than loading an MSVC PCH, and
re-verifies recorded inputs before reuse. The batch reports `built`, `reused`, `cached`,
`no_forced_include`, or `fallback` in the `pch` field; if prefix preparation or validation
fails, the unit is parsed with the original textual includes. Small batches may cost more
than they save, and headers whose behavior depends on the main file, timestamps, or other
volatile context should use standard analysis.

For a built or reused prefix, the first `prefix_diagnostics` entries in a unit's
`diagnostics` array come from header compilation. They repeat across consuming units.
Macro token pasting can produce a spelling with `generated: true` and an empty path.
Use the expansion location for navigation in that case.

Use `--engine-root` or `UCG_ENGINE_ROOT` to select the engine installation. Automatic
selection inspects both direct sources and generated unity-build members. For a single source
file, `--response FILE` can narrow `--auto` or translate a trusted MSVC response file with an
explicit engine root. Append trusted Clang options after `--`. The configuration fingerprint
incorporates the working directory, options, and any unity wrapper.

When a directory contains exactly one direct response and one verified Unity response
for the same member, automatic selection prefers Unity to preserve sibling context.
Use `--auto --response FILE` to select the direct input explicitly. Competing wrappers
and different build directories still require disambiguation. For UE 5.9 MSVC responses,
UCG keeps Clang's invalid constexpr diagnostic as a warning. Append
`-- -Werror=invalid-constexpr` to restore the error.

Project analysis matches indexed `.cpp` files with their corresponding `.cpp.obj.rsp` inputs.
Check every status—including `missing`, `ambiguous`, `skipped`, `partial`, and `failed`—since
an overall successful command can still contain unsuccessful members. `--limit` caps the number
of selected members in path order (including cache hits); omit it for a full pass. Cache hits
require a complete unit and matching hashes for all recorded inputs. Rebuild and reanalyze
after changing the include search environment, especially when new headers are added.

## Check reflected declarations

Run `ucg check-reflection LABEL Type::Function PATH.gen.cpp` with a single current `UFUNCTION`
declaration and its corresponding generated file under `MODULE/UHT`. The report returns line
numbers for registration, definition, header, and link candidates. Verify the module and
include path before relying on generated evidence, and regenerate artifacts with your normal
build if they may be stale.

The optional `--blueprint-text PATH` flag inspects UTF-8 exported node text for explicit
`FunctionReference` lines naming the same script module, class, and member. Binary assets,
self-references, dynamic bindings, and runtime targets are not verified by this flag; use
`blueprint` for supported binary assets. Neither command launches the editor or UHT.

## Check Windows DLL imports

Run `ucg check-imports Consumer.dll Provider.dll` on trusted x64 build outputs, keeping the
original provider filename intact. This compares named imports (including delay-loaded imports)
against the provider's export table without executing either binary. Inspect `missing`,
`same_machine`, `forwarded`, and `ordinals`. A missing direct dependency is reported separately.
Forwarded exports and ordinal-only references remain unverified, and matching names alone do
not guarantee ABI compatibility, runtime loading, or link success.

## MCP over stdio

`mcp-config` prints client configuration, and `mcp` serves newline-delimited JSON-RPC
(protocol `2025-06-18`). Use `mcp --inspect-only --brief` for compact investigations, or
`mcp-config --brief` to generate that configuration. No MCP tool invokes Clang.

In the example below, index `game` first (and register both `old` and `new` in the same
database for comparisons). Choose the property matching your client: the Codex entry is a
TOML string, while the other entries are JSON objects. After assigning `$config`, run only
the line for your client.

```powershell
$config = & $ucg --db $db mcp-config --brief | ConvertFrom-Json
$config.codex
$config.claude | ConvertTo-Json -Depth 8
$config.antigravity | ConvertTo-Json -Depth 8
```

Omit `--brief` from `mcp-config` to expose the full read-only tool set. The `query`,
`compare`, `explore`, `trace`, `unit`, and `path` tools use the lowercase versions of the
argument names shown in the tables above. For `inspect`, pass a single arguments object:

```json
{"items":[{"label":"game","name":"Actor::Run"},{"label":"game","name":"Run","calls":true},{"label":"old","against":"new","name":"Actor::Run"}]}
```

Each item may specify either `calls` or `against`, not both. `calls` starts with spelling
matches and attaches any available Clang evidence. Truncated responses contain at most eight
matches per label and do not establish complete coverage.

For a qualified query such as `Audio::Mixer::Open`, `calls` ranks the full spelling first,
then `Mixer::Open`, then calls on a local variable whose explicit type in the same block
matches the requested owner. Within each group, distinct spellings appear before repeats.
Treat `receiver_type` as a syntax hint. It cannot establish dispatch or resolve overloads.
For functions, check `definition: true` before treating a match as a definition.
A declaration alone can return `fallback: false`. Run `index` again to update older snapshots.

After reanalysis, qualified call searches also sample indexed Clang sites beyond the syntax
sample. Current, exact static targets rank first. Other static targets can still appear when
space remains, so check `clang.name`. The sample is bounded. For smart pointers, UCG separates
`operator->` from the method only when both token positions and declaration names agree.

Add `"source":true` to an item to retrieve a hash-verified call expression or short definition
(up to 512 UTF-8 bytes). When combined with `calls`, a unique short definition may appear as
`definition_candidate`; this is independent evidence and does not confirm the runtime target.
Refresh older indexes to populate definition spans, and check the source file directly if only
a signature is returned. Requesting original source text may transmit code to your model
provider.

File indexes are zero-based; prepend `file_root` (when present) to each path in `files`.
Brief responses may include a compact signature or hash-verified source snippet. Preserve
`fallback`, staleness, recovery, and ambiguity indicators when summarizing results, and read
the relevant file locally whenever the included evidence is insufficient.

## Activity and citations

The standalone GUI controls recording and embedded read access separately per Windows
profile, database, indexed root and label. Enabling embedded access exposes session titles,
IDs and evidence summaries to all viewers of that binding. The log under
`%USERPROFILE%\.unrealcodegraph\*.activity.db` omits source excerpts and raw requests.
Treat names as sensitive. Recording starts on opt-in and is best effort. A busy log may
drop events. Disabling recording leaves existing entries intact.

The default is 14 days and 1,000 items (configurable from 1–90 days and 10–5,000 items).
Expired items disappear from reads and are pruned on writes or settings changes. Only the
latest 200 items and up to eight hits each are displayed. Replay marks matching names in the
current graph. It cannot restore old files. Time and UTF-8 response text bytes count each MCP
batch once in the filtered view. They are not model token counts. Supply `UCG_SESSION_NAME`
for display. Grouping uses the first available value from `UCG_SESSION_ID`, `PASEO_AGENT_ID`,
`CODEX_THREAD_ID`, `CLAUDE_CODE_SESSION_ID`, or a connection ID. Use a dedicated process for
each session.

Request citations only when needed with `{"items":[{"label":"game","name":"Run","link":true}]}`.
Pass a returned match's `link` back as `name` with the same explicit label. Omit `calls`
and `against` on input links. The zero-based `linked_match` identifies the verified row.
Development builds add a path-independent `identity` to function and type pins.
New function pins distinguish a declaration from its definition. After a move, a link
to a body cannot silently switch to its header declaration or vice versa.
After checking the position (`resolution=exact`), a miss triggers matching by qualified
name and signature fingerprints. Clang USR and canonical type take priority when both
sides supply them. A unique match returns `moved`. Review `candidates` manually.
A miss returns `not_found` with `status=missing_reference` and `fallback=true`.
Older pins and call sites still require an exact position.
The result still carries the original uncertainty of the analysis.

- `ucg://v1/symbol?label=game&name=Run&mode=declarations` searches the current index.
  Modes are `declarations`, `calls` and GUI-only `related`. A pin adds the file's BLAKE3
  `hash` and one-based `line` and `column`. Only matches in the returned set can be verified.
- `ucg://v1/activity?label=game&id=42&batch=10-20-3` opens a visible local event in the GUI.
  Paste links into the search field. No OS-wide URL protocol handler is registered and no
  network access is needed—clicking a raw `ucg://` link in an external app will not launch
  UnrealCodeGraph. The host must choose the correct database. A link grants no access.

## Embed the explorer in a host

For a custom UI, set `UCG_EMBED_DATA_ONLY=1` on the `--embed` child process.
The version 1 ready message contains `dataOnly: true` instead of the HTML field:
`{"type":"ready","version":1,"label":"game","dataOnly":true}`.
Use the same fixed-label JSON requests directly over the pipes. Older versions may
still return HTML; discard it without evaluation when using your own renderer. Always verify
`version === 1`, `label`, and `dataOnly === true` before sending requests. To verify a binary
before attaching a host, check `ucg --version` (and compare SHA-256 hashes when testing
development builds that share the same `Cargo.toml` version string).

```text
bin\ucg-desktop.exe --embed --db "C:\Work\game.db" --label game
```

Launch one process per panel with redirected stdin/stdout, an absolute trusted DB path, and
an existing label. This mode opens no browser and listens on no network port. Because it can
read indexed files and any linked engine, only attach clients authorized for that workspace.
Keep process lifecycle, credentials, DB mapping, and index updates on the trusted host.

Communication uses UTF-8 JSON, one object per LF-terminated line. Read the initial
`{type:"ready",version:1,label,html}` message and verify both `version` and `label`. Keep
stderr separate. Apply the `sandbox` attribute before loading the returned HTML. The sole
wildcard `postMessage` transfers a fresh `MessagePort` to that specific opaque-origin frame.
Never add `allow-same-origin` or inject the HTML directly into the host page.

```js
const frame = document.createElement("iframe");
frame.title = "Code Graph";
frame.sandbox = "allow-scripts";
const {port1, port2} = new MessageChannel();
port1.onmessage = async ({data}) => {
    if (data.type === "request") {
        const result = await relay(data);
        port1.postMessage(result);
    } else if (data.type === "initialized") {
        port1.postMessage({type:"open", reference:{name:"Actor::Run"}});
    } else if (data.type === "share") {
        appendDraft(data.reference);
    }
};
frame.addEventListener("load", () => {
    frame.contentWindow.postMessage({type:"ucg.connect",version:1,locale:"en",theme:"system"}, "*", [port2]);
}, {once:true});
frame.srcdoc = ready.html;
container.append(frame);
```

This example assumes a trusted `container`, the validated `ready` message, and two host
callbacks. Implement `relay` by forwarding each `{type:"request",id,command}` message
unchanged to the process in order (limiting each input line to 32,768 bytes including LF),
and return the matching `{type:"result",id,data}`—including any `data.error`—within 60 seconds.
Do not log messages, as they may contain file paths and source code. The fixed-label API
accepts `init`, `search`, `neighbors`, `preview`, `pair`, `reference`, `clear`, `check` and
read-only `activity`. Panel search history stays in memory. The host may handle
`activitySession` messages after validating the agent in the active workspace.

After `initialized`, send `open` with either a symbol name or a complete reference. `selected`
tracks preview changes and may carry a `null` reference when cleared. Only explicit user
activation emits `share`, following another source hash check; implement `appendDraft` to
append the reference to an unsent draft.

Each versioned reference includes `label`, `origin`, relative path, line, column, hash, kind,
name, lookup, and any available signature, resolution, and target metadata (lines and columns
are 1-based). Pass the full reference when reopening a result; if a mismatch emits `rejected`,
do not substitute the first search hit. On teardown, close the port and stdin and discard
outstanding requests. After a workspace change or process failure, create a new panel and
session.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| The browser and CLI disagree | Compare the browser's DB path and label with the output of `ucg --db PATH list`. |
| Results are stale | Refresh the label, run `doctor`, and repeat any relevant Clang analysis. |
| Inputs are missing or ambiguous | Run `discover` and `analyze-project --plan` with the intended engine, target, and build configuration. Run your normal UE build to regenerate missing files. |
| An editor does not open | Verify its installation or URL handler, or use **Copy path** to open the file manually. |
| The language resets | Check write permissions for `%USERPROFILE%\.unrealcodegraph`. The GUI saves `en` or `ja` in `ui-language`. |

## Version and database policy

The CLI version follows `Cargo.toml`. During `0.x`, minor releases may change JSON schemas and
storage formats. Development builds on `master` may add features—such as opt-in MCP activity
recording, `ucg://` citations, and `UCG_EMBED_DATA_ONLY=1`—before the version string in
`Cargo.toml` is bumped for a release; compare SHA-256 hashes rather than relying on `--version`
alone when distinguishing pre-release builds from the published `v0.1.0` ZIP.

SQLite caches carry application ID `0x55434731` and storage version `1`; recognized unversioned
caches receive the marker on refresh, while unknown versions are rejected. In verified tests
against a `v0.1.0` database (`syntax_revision = 14`, no `call_sites` table), read-only commands
(`doctor`, `query`, `inspect`) continue to work, while running `index` upgrades the label's
syntax revision (`14` → `15`) and clears previously cached Clang `units`. Re-running `analyze`
or `analyze-project` rebuilds Clang units and creates the `call_sites` table used for qualified
call sampling.

Treat indexes as disposable caches. Keep the previous binary and database pair together until
the replacement passes `doctor` and representative queries. When upgrading, stop all watchers
and MCP servers, create a new database, index engine labels before dependent projects, rerun
semantic analysis, and update client settings. Never run different versions against the same
database. To downgrade, switch back to the previous binary and database pair. Cross-version
migration and rollback of an in-place upgrade are not supported.
