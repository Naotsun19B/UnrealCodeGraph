# UnrealCodeGraph

UnrealCodeGraph (ucg) indexes Unreal Engine C++ on Windows x64. Ask where a method
is declared, compare two engine installations, or give an MCP client read-only access
to a local index. Results include source locations and indicate when to check the source.

## Desktop browser

Extract the ZIP and double-click `bin/ucg-desktop.exe`. The embedded Japanese
interface opens in your default browser on a random IPv4 loopback port. No web
runtime installation or external service is required. Keep the private session URL
to yourself. **終了** stops the local process. Idle sessions expire after four minutes.

1. Choose **DB を開く** to open an existing trusted database. For a new workspace,
   choose **索引を追加** and **参照…** to select a project, plugin or C++ file, or paste a folder path.
2. Set a unique label and choose **索引を作成**. The default workspace is
   `%USERPROFILE%\.unrealcodegraph\workspace.db`. Choose **中止** to cancel indexing.
3. Select a label, enter a symbol or qualified suffix and press Enter.
   Choose **宣言** for declarations, **呼び出し** for spelling-only call sites,
   **関連箇所** for related evidence or **比較** with a second label for differences.
4. Select a result for a numbered source excerpt. **パスをコピー** copies its path.
   After edits use **更新**. Changed files are never shown as current evidence.
5. In declaration mode, select a graph node to inspect the call site or its arrow
   to search again. Incoming edges match by spelling. Outgoing edges use indexed
   definition files and caller names. Overloads may overlap. These are syntax
   candidates, limited to eight per direction, not runtime targets.
6. **エディターで開く** requests a file and line via an installed VS Code, Rider or
   Visual Studio in a standard location. VS Code and Rider can also use registered
   URL handlers. The last 30 distinct searches per
   database are saved locally under `%USERPROFILE%\.unrealcodegraph`. Use **消去**
   to clear the current database's history.
7. **Blueprint を調べる** reads supported uncooked UE5 assets directly. Select
   a function reference to search by name in the current C++ index. The owning
   type and runtime dispatch must still be checked.

To open a CLI workspace directly, run `ucg-desktop.exe --db C:\Work\game.db`.
The browser searches up to eight candidates per label. Use a more specific
qualified name to narrow the search. Compiler analysis stays on the CLI.

## Try it locally

Extract the entire Windows ZIP. Keep `bin` and `lib` together. The syntax index works
without an editor session, compiler installation or separate database server.
From the extracted directory, run these commands in PowerShell with your paths and symbol.

```powershell
$ucg = (Resolve-Path .\bin\ucg.exe).Path
$db = "$env:LOCALAPPDATA\game-code.db"
& $ucg --db $db --progress index game C:\Work\Game\Game.uproject
& $ucg --db $db query game 'AMyActor::BeginPlay'
& $ucg --db $db doctor game
& $ucg --db $db mcp-config --brief
```

Copy the printed settings into your MCP client. Keep the database outside source control.
Run `index` again after edits or start `watch game` in a second terminal with the same
`--db`. An engine can be indexed once and shared across project labels.

```powershell
& $ucg --db $db index ue C:\UE_5.9
& $ucg --db $db index sample C:\Work\Game\Game.uproject --engine ue
```

## Understanding results

Tree-sitter finds syntax candidates, including common Unreal macros. Conditional
compilation, overloads and parser recovery can change their meaning. Check the original
source when `fallback` is true. Missing evidence cannot establish removal of an API.

Optional Clang analysis uses trusted translation units. Real projects may require
generated headers, UBT response files, system headers and a matching toolchain.
Inspect the plan before analyzing a project. The tool does not run UBT or UHT.
Blueprint assets, runtime dispatch and link compatibility require separate verification.

The database can contain absolute paths, source text and build settings. Use a separate
database per trust boundary. Only open trusted inputs. A connected AI client may forward
returned source evidence to its provider. Review its permissions and data handling.

See the [CLI and MCP reference](REFERENCE.md) for examples, limitations and upgrades.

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
uses local installations specified by `UCG_UE58` and `UCG_UE59`.

Original code is licensed under [MIT](LICENSE). See [third-party notices](THIRD_PARTY_NOTICES.txt).
Unreal Engine, project sources and indexes are supplied locally by the user.
