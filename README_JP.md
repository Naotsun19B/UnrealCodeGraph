# UnrealCodeGraph

[English](README.md) · **日本語** · [CLI・MCP リファレンス](REFERENCE_JP.md)

[![Windows CI](https://github.com/Naotsun19B/UnrealCodeGraph/actions/workflows/windows.yml/badge.svg?branch=master)](https://github.com/Naotsun19B/UnrealCodeGraph/actions/workflows/windows.yml)

Windows x64 で Unreal Engine の C++ コードを探索するツールです。宣言や呼び出し元の検索、エンジンのバージョン間比較、Blueprint が参照する関数の調査ができます。専用ウィンドウ、ブラウザー、コマンドライン、読み取り専用の MCP サーバーで、同じローカルの SQLite 索引を利用できます。

**[Windows x64 版をダウンロード](https://github.com/Naotsun19B/UnrealCodeGraph/releases/latest)** · [リリースノート](https://github.com/Naotsun19B/UnrealCodeGraph/releases)

**Assets** から末尾が `-windows-x64.zip` のファイルを選びます。**Source code** には実行ファイルが含まれません。ダウンロードした ZIP を PowerShell の `Get-FileHash -Algorithm SHA256` で検証する場合は、同じ場所にある `.zip.sha256` の値と照合してください。

![SimulateMovement の呼び出し元と呼び出し先が各2件、下部に該当行を表示した画面](examples/explorer-ja.png)

## 同梱サンプルを試す

1. **Windows x64 版の ZIP を丸ごと展開**します。書き込み可能なフォルダーに `bin` と `lib` を並べたまま、`bin\ucg-desktop.exe` をダブルクリックして **専用ウィンドウ** または **既定のブラウザー** を選びます。サンプルには Unreal Engine、コンパイラー、別途用意するサーバーは不要です。
2. 空のワークスペースで **サンプルを試す** を押すと、索引を作成して手順3の検索結果を表示します。自分でラベルを付ける場合は **索引を追加** → **参照…** で [examples/Movement.cpp](examples/Movement.cpp) を選択し、ラベルに `GameEditor` と入力して **索引を作成** を押します。
3. **宣言** で `SimulateMovement` を検索します。グラフ中央のノードを選ぶと、10行目の定義が表示されます。左側の **TickComponent** の下にある **Movement.cpp:19** を選ぶと、19行目の呼び出し箇所が表示されます。関数名をクリックするか、Tab で関数名に移動して Enter を押すと、その関数を検索できます。
4. 左下の **終了** でローカルのプロセスを停止します。タブだけを閉じた場合、通信が途絶えてから通常4分で自動終了します。

![専用ウィンドウと既定のブラウザーを選べる起動画面](examples/startup-ja.png)

**次回からもこの方法で開く** にチェックを入れると、次回から選択画面を省略できます。左側の **次回の起動方法** で **毎回選ぶ**、**専用ウィンドウ**、**既定のブラウザー** に変更できます。

専用ウィンドウは PC にある Microsoft Edge WebView2 ランタイムを使います。起動できない場合は同じワークスペースをブラウザーで開くかどうかを選べます。ウィンドウを閉じると、処理中の索引作成に中止を要求し、ローカルプロセスを終了します。

今回だけ起動方法を指定するには `--window` または `--browser` を、選択画面を再表示するには `--choose` を使います。`.\bin\ucg-desktop.exe --window --db C:\Work\game.db` のように `--db` と併用できます。

初回はブラウザーまたは WebView の言語が日本語なら日本語、それ以外なら英語で開きます。画面右上の **English** と **日本語** で切り替えられます。選択は次回の起動時にも引き継がれます。CLI のオプションと JSON のキーは英語のままです。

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

GUI の検索結果はラベルごとに最大8件、グラフは呼び出し元と呼び出し先がそれぞれ最大8件です。多くの候補があるときは型名を含む修飾名で絞り込んでください。Tree-sitter で一般的な Unreal マクロを含む構文を解析しています。グラフの線は構文上の候補です。オーバーロード、別の型の同名メソッド、コンパイル条件、構文回復の影響を受けます。検索結果が空でも、API が削除されたとは断定できません。

### 解析結果を確かめる

- シグネチャを見て定義を選ぶと、その関数内の呼び出し先を表示します。グラフはドラッグで移動、Ctrl＋ホイールで拡大縮小できます。呼び出しは最大4階層まで展開でき、現在のグラフのページを SVG・PNG で保存できます。Blueprint のリンクは直近で調べた資産にある同名の参照候補です。
- Alt＋←／→ で検索を戻したり進めたりできます。入力欄の外で **?** を押すとショートカット一覧が開きます。区切りはドラッグするか、フォーカスを合わせて矢印キーで動かせます。
- ソースの前後を展開してコードをコピーできます。同じファイル名で拡張子が異なるヘッダーと実装は、索引内の対応先が一意なら切り替えられます。**比較** では左右の候補を選ぶと抜粋の差分が並びます。変更を判断する際は解析根拠とファイルの場所も確認してください。
- **マクロ展開** は最新かつ完全な Clang 解析が1構成だけある場合、対応する定義、インクルードパス、強制インクルードを使います。`analyze-project` で取得した UBT 設定も対象です。Unity ではラッパー内の定義を反映し、選んだファイルの行だけを表示します。複数構成や未対応の引数がある場合は単体展開に戻ります。条件分岐を判断するときは画面の構成表示を確認してください。
- サイドバーの **管理** から索引の鮮度確認、ラベル変更、索引削除ができます。索引を削除してもソースファイルは残ります。

## CLI と MCP を使う

GUI の既定の DB は `%USERPROFILE%\.unrealcodegraph\workspace.db`、CLI の既定は作業フォルダーの `ucg.db` です。先ほど登録したサンプルを調べるには、ZIP の展開先で PowerShell を開き、同じ DB を指定します。

```powershell
$ucg = (Resolve-Path .\bin\ucg.exe).Path
$db = "$env:USERPROFILE\.unrealcodegraph\workspace.db"
& $ucg --db $db query GameEditor SimulateMovement
& $ucg --db $db doctor GameEditor
& $ucg --db $db mcp-config --brief
```

出力された JSON から利用するクライアントの設定を取り出して登録します。コマンドはクライアントの設定ファイルを書き換えません。CLI で作成した別の DB をブラウザーで開く場合は `.\bin\ucg-desktop.exe --browser --db C:\Work\game.db` を実行してください。

複数のプロジェクトでエンジンの索引を共有する場合は、次のパスを手元の環境に合わせてください。編集後に `index` を再実行するか、別のターミナルで `watch` を起動しておきます。

```powershell
& $ucg --db $db index ue C:\UE_5.9
& $ucg --db $db --progress index game C:\Work\Game\Game.uproject --engine ue
& $ucg --db $db watch game
```

任意の Clang 解析には、生成済みヘッダー、UBT の応答ファイル、対応するツールチェーンが必要な場合があります。事前に [解析計画、Blueprint の対応範囲、MCP 設定](REFERENCE_JP.md) を確認してください。`fallback` が `true` の場合は元のソースと照合します。

## ローカルデータとプライバシー

- 単体版の GUI は `127.0.0.1` の自動割り当てポートに接続します。起動時の URL は共有しないでください。
- 起動方法、表示言語、テーマ、エディター、最近開いた DB のパス最大8件、DB ごとに直近30件の重複を除いた検索履歴を `%USERPROFILE%\.unrealcodegraph` に保存します。**消去** で現在の DB の履歴を削除できます。
- 専用ウィンドウは WebView2 のプロファイルを `%LOCALAPPDATA%\UnrealCodeGraph\WebView2` に保存します。
- 信頼できるファイルと索引だけを開いてください。DB には絶対パス、ソースの抜粋、ビルド設定が含まれることがあります。バージョン管理から除外し、アクセス権の異なるプロジェクトでは DB を分けてください。
- AI クライアントは取得した情報をプロバイダーへ送信する場合があります。接続前にクライアントの権限とデータの取り扱いを確認してください。

## 不具合を報告する

[GitHub Issues](https://github.com/Naotsun19B/UnrealCodeGraph/issues) で同じ報告があるかを確認し、見つからなければ新しい Issue を作成してください。ツールと Windows のバージョン、関連する場合は Unreal Engine のバージョン、使用した画面やコマンド、再現手順、期待した結果と実際の結果を記載してください。呼び出し先の誤検出には、解析方法と公開できる小さな再現例があると調査に役立ちます。

非公開コード、Unreal Engine のソース、DB、応答ファイル、セッション URL は投稿しないでください。スクリーンショットやログに個人のパスや認証情報が含まれていないかも確認してください。

## ソースからビルドする

開発には安定版 Rust の `x86_64-pc-windows-msvc` ターゲット、Visual Studio 2022 の C++ ビルドツール、Windows SDK、[LLVM 20.1.8 の Windows x64 開発用アーカイブ](https://github.com/llvm/llvm-project/releases/tag/llvmorg-20.1.8) を使用します。展開先で `include`、`lib`、`lib/clang/20/include` を含むフォルダーを `LLVM_ROOT` に設定し、リポジトリのルートで実行します。

```powershell
cargo build --release --locked
cargo test --release --locked
python packaging/package.py dist
```

パッケージ作成には Python 3.11 以降が必要です。配布用のバイナリを別途ビルドし、内容を検証して ZIP と SHA-256 ファイルを作成します。通常はスキップされる実機比較テストには `UCG_UE58` と `UCG_UE59` でローカルのインストール先を指定します。`UCG_UE57` も指定すると、旧版の宣言と該当メンバーが見つからない場合の判定も確認できます。

本プロジェクト独自のコードには [MIT ライセンス](LICENSE) を適用します。[第三者ライセンスの告知](THIRD_PARTY_NOTICES.txt) も参照してください。Unreal Engine、プロジェクトのソース、索引は利用者がローカルで用意します。
