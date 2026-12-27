# UnrealCodeGraph

[English](README.md) · **日本語** · [CLI・MCP リファレンス](REFERENCE_JP.md)

Windows x64 で Unreal Engine の C++ コードを探索するツールです。宣言や呼び出し元の検索、エンジンのバージョン間比較、Blueprint が参照する関数の調査ができます。ブラウザー、コマンドライン、読み取り専用の MCP サーバーで、同じローカルの SQLite 索引を利用できます。

![SimulateMovement の呼び出し元と呼び出し先が各2件、下部に該当行を表示した画面](examples/explorer-ja.png)

## 同梱サンプルを試す

1. **Windows x64 版の ZIP を丸ごと展開**します。書き込み可能なフォルダーに `bin` と `lib` を並べたまま、`bin\ucg-desktop.exe` をダブルクリックすると、既定のブラウザーで画面が開きます。サンプルには Unreal Engine、コンパイラー、別途用意するサーバーは不要です。
2. **索引を追加** → **参照…** で [examples/Movement.cpp](examples/Movement.cpp) を選択します。ラベルに `GameEditor` と入力し、**索引を作成** を押します。
3. **宣言** で `SimulateMovement` を検索します。グラフ中央のノードを選ぶと、10行目の定義が表示されます。左側の **TickComponent** の下にある **Movement.cpp:19** を選ぶと、19行目の呼び出し箇所が表示されます。関数名をクリックするか、Tab で関数名に移動して Enter を押すと、その関数を検索できます。
4. 左下の **終了** でローカルのプロセスを停止します。タブだけを閉じた場合、通信が途絶えてから通常4分で自動終了します。

初回はブラウザーの言語が日本語なら日本語、それ以外なら英語で開きます。画面右上の **English** と **日本語** で切り替えられます。選択は次回の起動時にも引き継がれます。CLI のオプションと JSON のキーは英語のままです。

サイドバー下部の **OS追従** は、OS のテーマ変更をすぐに反映します。**ライト** または **ダーク** を選ぶと、次回以降もそのテーマで起動します。[ライトテーマ](examples/explorer-ja-light.png)では C++ と Unreal マクロの色分けも明るい背景に合わせて変わります。

画面を開いて最初に Tab を押すと「検索欄へ移動」が表示されます。Enter でサイドバーを飛ばして検索できます。グラフが画面幅に収まらないときは検索対象を中央に表示します。左右にスクロールして呼び出し元・呼び出し先を確認できます。

## プロジェクトを調べる

**索引を追加** から `.uproject`、`.uplugin`、C++ ファイルを選ぶか、フォルダーのパスを貼り付けます。プロジェクトやエンジンのバージョンごとに別のラベルを付けてください。既存の信頼できるデータベースは **DB を開く** から選べます。編集後は対象ラベルを選び **更新** を押します。**中止** を押すと次のチェックポイントで更新を取り消します。

| 目的 | 操作 |
| --- | --- |
| 宣言を探す | Ctrl+K で検索欄に移動し、`SButton::FArguments::Text` などの名前を入力して Enter を押します。検索欄で Esc を押すか × をクリックすると、履歴を残して検索語を消せます。 |
| 呼び出し関係を辿る | **宣言** で関数を検索し、グラフ内の関数名から次の関数を検索します。**呼び出し** では名前が一致する呼び出し箇所を一覧できます。 |
| 関連コードを探す | **関連箇所** でデリゲート操作や継承関係などの候補を確認します。 |
| バージョンを比較する | 同じ DB に両方のバージョンを登録し、**比較** で比較先のラベルを選択します。 |
| ソースを開く | 検索結果と VS Code、Rider、Visual Studio のいずれかを選び、**エディターで開く** を押します。IDE がなくても **パスをコピー** が使えます。 |
| Blueprint を調べる | **Blueprint を調べる** で対応するクック前の UE5 `.uasset` を選びます。関数参照を選択すると、現在の C++ 索引を関数名で検索します。 |

ブラウザーの検索結果はラベルごとに最大8件、グラフは呼び出し元と呼び出し先がそれぞれ最大8件です。多くの候補があるときは型名を含む修飾名で絞り込んでください。Tree-sitter で一般的な Unreal マクロを含む構文を解析しています。グラフの線は構文上の候補です。オーバーロード、別の型の同名メソッド、コンパイル条件、構文回復の影響を受けます。検索結果が空でも、API が削除されたとは断定できません。

## CLI と MCP を使う

ブラウザーの既定の DB は `%USERPROFILE%\.unrealcodegraph\workspace.db`、CLI の既定は作業フォルダーの `ucg.db` です。先ほど登録したサンプルを調べるには、ZIP の展開先で PowerShell を開き、同じ DB を指定します。

```powershell
$ucg = (Resolve-Path .\bin\ucg.exe).Path
$db = "$env:USERPROFILE\.unrealcodegraph\workspace.db"
& $ucg --db $db query GameEditor SimulateMovement
& $ucg --db $db doctor GameEditor
& $ucg --db $db mcp-config --brief
```

出力された JSON から利用するクライアントの設定を取り出して登録します。コマンドはクライアントの設定ファイルを書き換えません。CLI で作成した別の DB をブラウザーで開く場合は `.\bin\ucg-desktop.exe --db C:\Work\game.db` を実行してください。

複数のプロジェクトでエンジンの索引を共有する場合は、次のパスを手元の環境に合わせてください。編集後に `index` を再実行するか、別のターミナルで `watch` を起動しておきます。

```powershell
& $ucg --db $db index ue C:\UE_5.9
& $ucg --db $db --progress index game C:\Work\Game\Game.uproject --engine ue
& $ucg --db $db watch game
```

任意の Clang 解析には、生成済みヘッダー、UBT の応答ファイル、対応するツールチェーンが必要な場合があります。事前に [解析計画、Blueprint の対応範囲、MCP 設定](REFERENCE_JP.md) を確認してください。`fallback` が `true` の場合は元のソースと照合します。

## ローカルデータとプライバシー

- ブラウザーは `127.0.0.1` の自動割り当てポートに接続します。起動時の URL は共有しないでください。
- 表示言語、テーマ、DB ごとに直近30件の重複を除いた検索履歴を `%USERPROFILE%\.unrealcodegraph` に保存します。**消去** で現在の DB の履歴を削除できます。
- 信頼できるファイルと索引だけを開いてください。DB には絶対パス、ソースの抜粋、ビルド設定が含まれることがあります。バージョン管理から除外し、アクセス権の異なるプロジェクトでは DB を分けてください。
- AI クライアントは取得した情報をプロバイダーへ送信する場合があります。接続前にクライアントの権限とデータの取り扱いを確認してください。

## ソースからビルドする

開発には安定版 Rust の `x86_64-pc-windows-msvc` ターゲット、Visual Studio 2022 の C++ ビルドツール、Windows SDK、[LLVM 20.1.8 の Windows x64 開発用アーカイブ](https://github.com/llvm/llvm-project/releases/tag/llvmorg-20.1.8) を使用します。展開先で `include`、`lib`、`lib/clang/20/include` を含むフォルダーを `LLVM_ROOT` に設定し、リポジトリのルートで実行します。

```powershell
cargo build --release --locked
cargo test --release --locked
python packaging/package.py dist
```

パッケージ作成には Python 3.11 以降が必要です。配布用のバイナリを別途ビルドし、内容を検証して ZIP と SHA-256 ファイルを作成します。通常はスキップされる実機比較テストには `UCG_UE58` と `UCG_UE59` でローカルのインストール先を指定します。

本プロジェクト独自のコードには [MIT ライセンス](LICENSE) を適用します。[第三者ライセンスの告知](THIRD_PARTY_NOTICES.txt) も参照してください。Unreal Engine、プロジェクトのソース、索引は利用者がローカルで用意します。
