# UnrealCodeGraph

**English** · [日本語](README_JP.md) · [CLI and MCP reference](REFERENCE.md)

[![Windows CI](https://github.com/Naotsun19B/UnrealCodeGraph/actions/workflows/windows.yml/badge.svg?branch=master)](https://github.com/Naotsun19B/UnrealCodeGraph/actions/workflows/windows.yml)

Explore Unreal Engine C++ codebases on Windows x64. Find declarations and possible callers,
compare engine versions, and look up C++ symbols referenced by Blueprints.
The desktop app, browser UI, CLI, and read-only MCP server all share a single local SQLite index.

**[Download for Windows x64](https://github.com/Naotsun19B/UnrealCodeGraph/releases/latest)** · [Release notes](https://github.com/Naotsun19B/UnrealCodeGraph/releases)

Under **Assets**, download the archive ending in `-windows-x64.zip` (the **Source code**
archives do not include executables). To verify the download, run
`Get-FileHash -Algorithm SHA256` on the ZIP file and compare the output with the accompanying `.zip.sha256` file.

> **New in [v0.2.0](https://github.com/Naotsun19B/UnrealCodeGraph/releases/tag/v0.2.0)**
> Record MCP lookups with your permission, replay an investigation, and reopen verified
> locations with `ucg://` links. Integrations can request structured data with
> `UCG_EMBED_DATA_ONLY=1`. If you use Clang, rerun analysis after refreshing a v0.1.0 index.

![The call graph for SimulateMovement showing two callers, two callees, and a source preview](examples/explorer-en.png)

## Try the included example

1. Extract the **entire Windows x64 ZIP** to a writable folder, keeping `bin` and `lib` together.
   Double-click `bin\ucg-desktop.exe` and choose **App window** or **Default browser**.
   No Unreal Engine installation, compiler, or separate server is required to try this example.
2. In an empty workspace, click **Try Movement.cpp** to index the sample and jump straight to the
   search in step 3. To set your own label instead, click **Add index** → **Browse…**, select
   [examples/Movement.cpp](examples/Movement.cpp), enter `GameEditor` as the label, and click **Create index**.
3. In **Declarations**, search for `SimulateMovement`. Selecting the center node opens its
   definition on line 10. Select **Movement.cpp:19** under **TickComponent** to preview the
   call site. Click any function name (or focus it and press Enter) to search for it.
4. Click **Exit** in the sidebar to stop the local process. Closing only the browser tab
   leaves the process running until the idle timeout expires (four minutes by default).

![Startup dialog for choosing between the app window and the default browser](examples/startup-en.png)

Check **Remember my choice** to skip this prompt in the future. You can change it later from
**Next launch** in the sidebar, choosing between **Ask each time**, **App window**, and **Default browser**.
The app window uses the installed Microsoft Edge WebView2 Runtime; if it cannot start,
you can open the same workspace in your browser instead. Closing the app window stops its
local process and cancels any active indexing.

To override the launch mode for a single session, pass `--window` or `--browser`, or pass
`--choose` to show the prompt again. These options can be combined with `--db`, for example:
`.\bin\ucg-desktop.exe --window --db C:\Work\game.db`.

On first launch, the UI defaults to Japanese if your browser or WebView is set to Japanese,
and English otherwise. You can switch between **English** and **日本語** at the top right,
and your choice persists across launches. CLI options and JSON keys always remain in English.

In the sidebar, **System** automatically follows your OS theme, while **Light** and **Dark**
keep a fixed theme across launches. The [light theme](examples/explorer-en-light.png)
uses a dedicated palette for C++ syntax and Unreal macros.

Pressing Tab right after opening the page lets you skip the sidebar and jump straight to search.
When a graph is wider than the window, it opens centered on the selected function; scroll
horizontally to explore its callers and callees.

## Explore a project

Click **Add index** to index a `.uproject`, `.uplugin`, C++ file, or pasted folder path.
Give each project or engine version its own label. Use **Open DB** to switch to an
existing trusted database, **Refresh** to update the selected label after editing files,
and **Stop** to cancel an in-progress index update at the next checkpoint.

| Goal | In the GUI |
| --- | --- |
| Locate a declaration | Press Ctrl+K, enter a symbol name such as `SButton::FArguments::Text`, and press Enter. Press Escape in the search field or click × to clear the query without deleting history. |
| Follow calls | In **Declarations**, select a function and click names in the graph to explore related functions. Use **Calls** to list call sites by name. |
| Find related code | Use **Related** to view candidates such as delegate operations and inheritance relationships. |
| Compare two versions | Index both versions in the same database, switch to **Compare**, and select the second label. |
| Open the source | Select a result, choose VS Code, Rider, or Visual Studio, and click **Open in editor**. **Copy path** works without an IDE. |
| Inspect a Blueprint | Click **Inspect Blueprint** and select a supported uncooked UE5 `.uasset`. Select any function reference to search the current C++ index by name. |

The GUI displays up to eight candidates per label and up to eight call sites per direction;
use a qualified name to narrow broad searches. Tree-sitter recognizes common Unreal macros,
and graph edges represent syntax-level matches. Because overloads, unrelated methods sharing
the same name, build conditions, and parser recovery can all affect results, a missing match
does not prove that an API was removed.

### Explore the evidence

- Select a definition by its signature to see outgoing calls in that function body. Drag to pan
  the graph, use Ctrl+wheel to zoom, and expand calls up to four levels deep. You can export
  the current graph view as SVG or PNG. Blueprint links match symbols by name against the
  most recently inspected asset.
- Press Alt+Left and Alt+Right to navigate search history, and press **?** outside text fields
  to view keyboard shortcuts. Resize panes by dragging the dividers or focusing them and using
  the arrow keys.
- Expand the source excerpt, copy code, or switch between a matching header and implementation
  file when a unique pair with the same base name exists in the index. **Compare** aligns
  excerpts from two selected candidates side by side; always verify the evidence and file
  locations before inferring a change.
- **Macro expansion** uses supported defines, include paths, and forced includes when a single
  up-to-date, complete Clang analysis is available (including UBT settings from `analyze-project`).
  Unity-build previews incorporate the wrapper context while displaying only the selected source file.
  When multiple configurations or unsupported flags are present, it falls back to a standalone
  preview. Check the configuration indicator before relying on conditional code.
- Use **Manage** in the sidebar to check index freshness, rename a label, or remove an index.
  Removing an index leaves your source files untouched.

### Follow an AI investigation

Open **AI activity → Recording settings** for the selected label to configure local MCP
activity logging. Both **Record MCP activity** and **Allow embedded access** are off by
default, and are stored per Windows profile, database, indexed root, and label.

- **What is saved and retention:** Records session identifiers, session titles, queried
  symbols, and result summaries under `%USERPROFILE%\.unrealcodegraph\*.activity.db`
  (source excerpts and raw requests are omitted). Retention defaults to **14 days** and
  **1,000 entries** (configurable from 1–90 days and 10–5,000 entries; the UI displays the
  latest 200 entries). Clearing search history does not delete this log; use **Clear log**
  in **Recording settings** to remove it.
- **Embedded read access:** Enabling **Allow embedded access** exposes recorded session
  titles, IDs, and summaries to all viewers of that label in an embedded host.
- **Investigation timeline:** After running queries through the local MCP server on the
  same database, filter by **Session** or query type (**All queries**, **Needs verification**,
  **Repeated queries**), toggle **Auto-refresh**, and use **Replay** / **Pause** or the
  timeline slider to step through matching symbol names in the current graph.
- **`ucg://` links and re-verification:** Click **Copy UCG link** to copy a `ucg://v1/symbol`
  link (optionally pinned with a BLAKE3 file `hash` and 1-based `line` and `column`), or copy
  an activity event link (`ucg://v1/activity?label=...&id=...&batch=...`). Paste links into
  the GUI search field with the same label selected, or pass a `ucg://v1/symbol` link as
  `name` to MCP `inspect` to verify the exact row (zero-based `linked_match`).
- **Development builds after v0.2.0** can follow moved functions and types. Freeze an index
  under **Manage** before refactoring, refresh the live label, then use **Compare** to review
  callers, callees and inheritance in side-by-side graphs. See [snapshot and matching limits](REFERENCE.md#freeze-and-compare-indexes).
- **Not an OS URL handler:** `ucg://` links are resolved only inside UnrealCodeGraph or an
  integrating host app. UnrealCodeGraph does not register a Windows protocol handler, so
  opening a raw `ucg://` link from another app will not launch it.

![AI activity timeline showing recorded MCP queries for SimulateMovement](examples/activity-en.png)

See [activity and citations](REFERENCE.md#activity-and-citations) for link formats and
environment variables.

### Embed in a host app and optional integrations

External hosts can embed the explorer over stdio with `ucg-desktop.exe --embed --db PATH --label LABEL`
without opening a browser or network port. For custom UIs, set `UCG_EMBED_DATA_ONLY=1` so the
version 1 `ready` message returns `dataOnly: true` instead of HTML (verify `version` and
`label`, and discard HTML from older binaries without evaluation). See
[Embed the explorer in a host](REFERENCE.md#embed-the-explorer-in-a-host) for message limits,
version checks, and security constraints.

As an optional integration, [AgenticDevelopmentFramework (ADF)](https://github.com/Naotsun19B/AgenticDevelopmentFramework)
provides project-dedicated MCP setup, automatic syntax index refreshes while connected, and a
native [Paseo Code Graph](https://github.com/Naotsun19B/AgenticDevelopmentFramework/blob/master/docs/paseo-code-graph.md)
panel (Japanese docs: [project setup](https://github.com/Naotsun19B/AgenticDevelopmentFramework/blob/master/docs/unreal-code-graph.md)).

## AI benchmark

In a six-question C++ lookup task, all three clients scored **18/18** using compact,
batched evidence. The table below compares medians across three runs against MCP text
search and file reads. Elapsed time covers the agent session after indexing.

| Client | Fewer calls | Less elapsed time | Fewer processed tokens |
|---|---:|---:|---:|
| Codex | 92.9% | 15.7% | 40.4% |
| Claude Code | 95.0% | 59.5% | 55.5% |
| Antigravity | 81.8% | 32.1% | 7.3% |

These development runs used different prompts across modes, and a separate code-editing task
processed more tokens when using graph tools. See the [benchmark report](BENCHMARK.md) for
per-run data, answer-format checks, and limitations.

## Use the CLI and MCP

The GUI defaults to `%USERPROFILE%\.unrealcodegraph\workspace.db`, while the CLI defaults to
`ucg.db` in the current working directory. To query the example you just indexed, run the
following in PowerShell from the extracted folder:

```powershell
$ucg = (Resolve-Path .\bin\ucg.exe).Path
$db = "$env:USERPROFILE\.unrealcodegraph\workspace.db"
& $ucg --db $db query GameEditor SimulateMovement
& $ucg --db $db doctor GameEditor
& $ucg --db $db mcp-config --brief
```

Copy the settings for your client from the JSON output (`mcp-config` does not modify client
files), restart or reconnect the client's MCP server, and run a first lookup such as
`inspect` with `{"items":[{"label":"GameEditor","name":"SimulateMovement"}]}` (or test the
same call from the CLI via `& $ucg --db $db inspect '{"label":"GameEditor","name":"SimulateMovement"}'`).
To open a different CLI database in the browser, run
`.\bin\ucg-desktop.exe --browser --db C:\Work\game.db`.

To share a single engine index across projects, replace the sample paths below with your own.
Run `index` again after edits, or keep `watch` running in a separate terminal.

```powershell
& $ucg --db $db index ue C:\UE_5.9
& $ucg --db $db --progress index game C:\Work\Game\Game.uproject --engine ue
& $ucg --db $db watch game
```

Optional Clang analysis may require generated headers, UBT response files, and a
matching toolchain. Review the [analysis plan, Blueprint support, and MCP settings](REFERENCE.md)
before running it on a project, and verify against the original source whenever `fallback` is true.

### Upgrading from v0.1.0

Before upgrading, stop all `watch` and `mcp` processes and keep your previous binary and
database pair together until the new setup passes `doctor` and representative queries.
Existing `v0.1.0` databases can still be read, but refreshing a label with `index` updates
its syntax revision (`14` → `15`) and clears cached Clang units; re-run `analyze` or
`analyze-project` to restore Clang evidence and populate the `call_sites` index for qualified
call sampling. For the cleanest upgrade, create a fresh database—see
[Version and database policy](REFERENCE.md#version-and-database-policy).

## Local data and privacy

- MCP activity and embedded access are both off by default. The optional local activity
  database includes session titles, IDs and symbol names. Clearing search history leaves
  this log intact. Use **AI activity → Recording settings → Clear log** to remove it.

- The standalone GUI binds to a random port on `127.0.0.1`. Keep the session URL private.
- Startup choice, language, theme, editor preference, up to eight recent database paths, and
  the last 30 distinct searches per database are stored under `%USERPROFILE%\.unrealcodegraph`.
  Click **Clear** to remove search history for the current database.
- The app window stores its WebView2 profile in `%LOCALAPPDATA%\UnrealCodeGraph\WebView2`.
- Only open trusted files and indexes. Databases may contain absolute paths, source excerpts,
  and build settings—keep them out of source control and use separate databases for projects
  with different access restrictions.
- Connected AI clients may send returned code evidence to their model provider. Review your
  client's permissions and data-handling policies before connecting it.

## Report a problem

[Search existing issues or open a new one on GitHub](https://github.com/Naotsun19B/UnrealCodeGraph/issues).
Please include the tool version, Windows version, Unreal Engine version (if relevant), the
interface you used, steps to reproduce, and both the expected and observed behavior. For an
incorrect call target, include the analysis mode and a small reproducible example you can
share publicly. Keep private code, Unreal Engine source, database files, response files, and
session URLs out of public reports, and check screenshots and logs for local paths or
credentials before posting.

## Build from source

Building requires stable Rust with the `x86_64-pc-windows-msvc` target, Visual Studio 2022 C++
build tools, a Windows SDK, and the [LLVM 20.1.8 Windows x64 development archive](https://github.com/llvm/llvm-project/releases/tag/llvmorg-20.1.8).
Set `LLVM_ROOT` to the extracted directory containing `include`, `lib`, and
`lib/clang/20/include`, then run the following from the repository root:

```powershell
cargo build --release --locked
cargo test --release --locked
python packaging/package.py dist
```

Packaging requires Python 3.11 or later. It builds a separate release binary, verifies the
package contents, and produces a ZIP archive along with its SHA-256 checksum file. The optional
ignored tests use local Unreal Engine installations specified via `UCG_UE58` and `UCG_UE59`
(set `UCG_UE57` as well to include earlier API and missing-member cases).

Original code is licensed under the [MIT License](LICENSE). See [third-party notices](THIRD_PARTY_NOTICES.txt).
Unreal Engine, project sources, and indexes are supplied locally by the user.
