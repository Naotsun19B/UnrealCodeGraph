# UnrealCodeGraph

**English** · [日本語](README_JP.md) · [CLI and MCP reference](REFERENCE.md)

[![Windows CI](https://github.com/Naotsun19B/UnrealCodeGraph/actions/workflows/windows.yml/badge.svg?branch=master)](https://github.com/Naotsun19B/UnrealCodeGraph/actions/workflows/windows.yml)

Explore Unreal Engine C++ on Windows x64. Find declarations and possible callers,
compare engine versions, or look up C++ names referenced by a Blueprint.
The app window, browser, command line and read-only MCP server share a local SQLite index.

**[Download for Windows x64](https://github.com/Naotsun19B/UnrealCodeGraph/releases/latest)** · [Release notes](https://github.com/Naotsun19B/UnrealCodeGraph/releases)

Under **Assets**, choose the ZIP ending in `-windows-x64.zip`. The **Source code**
archives contain no executables. To verify the download, compare the output of
`Get-FileHash -Algorithm SHA256` on the ZIP with the accompanying `.zip.sha256` file.

![The call graph for SimulateMovement with two callers, two callees and a source preview](examples/explorer-en.png)

## Try the included example

1. Extract the **entire Windows x64 ZIP** to a writable folder. Keep `bin` and `lib` together.
   Double-click `bin\ucg-desktop.exe`. Choose **App window** or **Default browser**.
   This example requires no Unreal installation, compiler or separate server.
2. In an empty workspace, **Try Movement.cpp** indexes the sample and opens the
   search in step 3. To set your own label, choose **Add index** → **Browse…** and select [examples/Movement.cpp](examples/Movement.cpp).
   Enter `GameEditor` as the label and choose **Create index**.
3. In **Declarations**, search for `SimulateMovement`. The center node opens the
   definition on line 10. Select **Movement.cpp:19** under **TickComponent** to
   preview the call. Select the function name or focus it and press Enter to search for it.
4. Choose **Exit** in the sidebar to stop the local process. Closing the tab
   leaves the process running until the idle timeout (normally four minutes).

![Startup options for the app window and the default browser](examples/startup-en.png)

Check **Remember my choice** to skip the prompt. In the sidebar, **Next launch**
switches between **Ask each time**, **App window** and **Default browser**.
The app window uses the installed Microsoft Edge WebView2 Runtime. If it
cannot start, you can open the same workspace in your browser. Closing the
app window stops its local process and requests cancellation of active indexing.

Use `--window` or `--browser` for a single launch, or `--choose` to show the
prompt again. These options work with `--db`, for example
`.\bin\ucg-desktop.exe --window --db C:\Work\game.db`.

On first launch, a Japanese browser or WebView selects Japanese. Other languages
default to English. Switch between **English** and **日本語** at the top right.
The choice persists across launches. CLI options and JSON keys stay in English.

In the sidebar, **System** follows changes to the OS theme. Choose **Light** or
**Dark** to keep a fixed theme across launches. The [light theme](examples/explorer-en-light.png)
uses a separate palette for C++ syntax and Unreal macros.

The first Tab stop lets you skip the sidebar and go straight to search.
When the graph is wider than the window, it opens on the selected function.
Scroll horizontally to explore callers and callees.

## Explore a project

Use **Add index** for a `.uproject`, `.uplugin`, C++ file or a pasted folder path.
Give each project or engine version its own label. **Open DB** selects an
existing trusted database. **Refresh** updates the selected label after edits.
**Stop** cancels an index update at a checkpoint.

| Goal | In the GUI |
| --- | --- |
| Locate a declaration | Press Ctrl+K, enter a name such as `SButton::FArguments::Text` and press Enter. Press Escape in the search field or click × to clear the query without deleting history. |
| Follow calls | In **Declarations**, select a function. Select names in the graph to explore related functions. **Calls** lists sites by spelling. |
| Find related code | **Related** shows candidates such as delegate operations and inheritance. |
| Compare two versions | Index both versions in one database. Choose **Compare** and select the second label. |
| Open the source | Select a result, choose VS Code, Rider or Visual Studio and click **Open in editor**. **Copy path** works without an IDE. |
| Inspect a Blueprint | Choose **Inspect Blueprint** and select a supported uncooked UE5 `.uasset`. Select a function reference to search the current C++ index by name. |

The GUI shows up to eight candidates per label and up to eight call sites
per direction. Narrow broad searches with a qualified name. Tree-sitter recognizes
common Unreal macros. Graph edges are syntax matches. Overloads, unrelated
methods with the same name, build conditions and parser recovery can affect
the results. A missing match cannot prove that an API was removed.

### Explore the evidence

- Choose a definition by signature to see calls in that body. Drag the graph to pan,
  use Ctrl+wheel to zoom and expand calls up to four levels. SVG and PNG capture
  the current graph page. A Blueprint link matches a name in the last inspected asset.
- Use Alt+Left and Alt+Right to revisit searches. Press **?** outside text fields
  for shortcuts. Drag the dividers or focus them and use the arrow keys.
- Expand the source excerpt, copy code or switch to a unique indexed header or
  implementation with the same file stem. **Compare** aligns excerpts from two
  selected candidates. Check the evidence and file locations before inferring a change.
- **Macro expansion** uses supported defines, include paths and forced includes from
  one current complete Clang analysis, including UBT settings from `analyze-project`.
  Unity previews include the wrapper context and show only the selected source.
  Multiple configurations or unsupported flags use a standalone preview.
  Check the configuration marker before relying on conditional code.
- Manage labels in the sidebar to check freshness, rename an index or remove it.
  Removing an index leaves the source files intact.

## AI benchmark

In a six-question C++ lookup task, all three clients scored **18/18** with compact
batched evidence. The table compares medians over three runs against MCP text
search and file reads. Elapsed time covers the agent session after indexing.

| Client | Fewer calls | Less elapsed time | Fewer processed tokens |
|---|---:|---:|---:|
| Codex | 92.9% | 15.7% | 40.4% |
| Claude Code | 95.0% | 59.5% | 55.5% |
| Antigravity | 81.8% | 32.1% | 7.3% |

These development runs used different prompts. A separate code editing task
used more tokens with graph tools. See the [benchmark](BENCHMARK.md) for
per-run data, answer format checks and limitations.

## Use the CLI and MCP

The GUI defaults to `%USERPROFILE%\.unrealcodegraph\workspace.db`.
The CLI defaults to `ucg.db` in the working directory. To query the example
you just indexed, run this in PowerShell from the extracted folder.

```powershell
$ucg = (Resolve-Path .\bin\ucg.exe).Path
$db = "$env:USERPROFILE\.unrealcodegraph\workspace.db"
& $ucg --db $db query GameEditor SimulateMovement
& $ucg --db $db doctor GameEditor
& $ucg --db $db mcp-config --brief
```

Copy the settings for your client from the JSON output. The command does
not edit client files. To open a different CLI database in the browser,
run `.\bin\ucg-desktop.exe --browser --db C:\Work\game.db`.

For a shared engine index, replace the sample paths below. Run `index` again
after edits or keep `watch` running in a separate terminal.

```powershell
& $ucg --db $db index ue C:\UE_5.9
& $ucg --db $db --progress index game C:\Work\Game\Game.uproject --engine ue
& $ucg --db $db watch game
```

Optional Clang analysis may need generated headers, UBT response files and a
matching toolchain. Review the [analysis plan, Blueprint support and MCP settings](REFERENCE.md)
before using it on a project. Check the original source when `fallback` is true.

## Local data and privacy

- The standalone GUI uses a random port on `127.0.0.1`. Keep the session URL private.
- Startup choice, language, theme, editor, up to eight recent database paths and the last 30 distinct searches per database are stored under
  `%USERPROFILE%\.unrealcodegraph`. **Clear** removes the current database's history.
- The app window stores its WebView2 profile in `%LOCALAPPDATA%\UnrealCodeGraph\WebView2`.
- Open only trusted files and indexes. Databases can contain absolute paths,
  source excerpts and build settings. Keep them out of source control and use
  separate databases for projects with different access restrictions.
- An AI client may send returned evidence to its provider. Review the client's
  permissions and data handling before connecting it.

## Report a problem

[Search or open a GitHub issue](https://github.com/Naotsun19B/UnrealCodeGraph/issues).
Include the tool version, Windows version, Unreal version if relevant, the interface
you used, steps to reproduce, and what you expected and observed. For a wrong
call target, include the analysis mode and a small example you can publish.
Keep private code, Unreal Engine source, database files, response files and
session URLs out of public reports. Check screenshots and logs for local paths
and credentials before posting.

## Build from source

Use stable Rust with the `x86_64-pc-windows-msvc` target, Visual Studio 2022 C++ tools,
a Windows SDK and the [LLVM 20.1.8 Windows x64 development archive](https://github.com/llvm/llvm-project/releases/tag/llvmorg-20.1.8).
Set `LLVM_ROOT` to the extracted directory containing `include`, `lib` and
`lib/clang/20/include`. Run from the repository root.

```powershell
cargo build --release --locked
cargo test --release --locked
python packaging/package.py dist
```

Packaging requires Python 3.11 or later. It builds a separate release binary, checks
the package contents and creates a ZIP and SHA-256 file. The optional ignored test
uses local installations specified by `UCG_UE58` and `UCG_UE59`. Set `UCG_UE57`
to include the earlier API and missing-member cases.

Original code is licensed under [MIT](LICENSE). See [third-party notices](THIRD_PARTY_NOTICES.txt).
Unreal Engine, project sources and indexes are supplied locally by the user.
