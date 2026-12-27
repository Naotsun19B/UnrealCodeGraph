# CLI・MCP リファレンス

[使い始める](README_JP.md) · [English](REFERENCE.md) · **日本語**

表の `ucg` は `.\bin\ucg.exe` を表します。ZIP の展開先で PowerShell を開き、ブラウザーと同じ DB を指定します。先に[サンプル](README_JP.md)を索引化するか、`$db` に既存の DB を指定してください。

```powershell
$ucg = (Resolve-Path .\bin\ucg.exe).Path
$db = "$env:USERPROFILE\.unrealcodegraph\workspace.db"
& $ucg --db $db list
```

基本形は `ucg --db PATH COMMAND` です。CLI の既定の DB は作業フォルダーの `ucg.db` です。常駐させるプロセスには絶対パスを指定してください。結果は標準出力に JSON で出力します。`--progress` を指定すると標準エラー出力に進捗が表示されます。各コマンドの詳細は `ucg COMMAND --help` で確認できます。表の大文字の引数は手元の値に置き換えてください。

## ローカル索引の管理

| コマンド | 処理 |
| --- | --- |
| `setup LABEL [INPUT] [--engine LABEL]` | プロジェクトまたはプラグインを1件検出して索引を作成 |
| `index LABEL SOURCE [--engine LABEL]` | ファイル、フォルダー、エンジン、プロジェクトやプラグインの記述ファイルから索引を更新 |
| `discover [INPUT]` | 記述ファイル、エンジンのインストール先、生成済み応答ファイルを検出 |
| `list` | 登録先、共有エンジン、ディスク使用量を表示 |
| `doctor LABEL` | 索引の鮮度、解析範囲、ローカル環境を確認 |
| `watch LABEL [--interval SECONDS] [--once]` | 既定では30秒ごとに更新 |
| `rebuild LABEL` | 登録済みの対象を強制的に再索引 |
| `remove LABEL --confirm` | 指定ラベルの索引を削除 |

`--cancel-file PATH` を指定して起動し、そのパスにファイルを作成すると、次のチェックポイントで中止します。構文索引の更新はロールバックされます。バッチ解析は翻訳単位ごとに保存するため、途中で中止しても完了分は残ります。保守作業の前にほかの書き込みプロセスを停止してください。

## 検索と調査

| コマンド | 得られる情報 |
| --- | --- |
| `query LABEL NAME` | 宣言、呼び出し、依存関係 |
| `compare LEFT RIGHT NAME` | 変更点と両側の根拠 |
| `inspect ITEM...` | 1〜12個の JSON オブジェクトを指定順で調査した結果 |
| `unit LABEL SOURCE CONFIGURATION` | 保存された翻訳単位の解析結果 |
| `path LABEL SOURCE CONFIGURATION FROM TO` | 1つの翻訳単位内の静的な呼び出し経路 |
| `trace LABEL FROM TO` | 解析済みソースをまたぐ静的な経路 |
| `explore LABEL MODE NAME` | モード別の調査結果 |

`explore old,new history Type::Method` はラベルを指定順に調べます。`related` はデリゲート操作などの構文上の関係、`reflection` は命名規則に基づくリフレクション宣言と C++ 実装の対応を調べます。`dependencies` はモジュールの依存規則を列挙します。Editor や Game に関する一部の単純な条件を判別できますが、任意の C# 式を評価することはできません。

`symbol`、`impact`、`flow`、`overrides` は Clang の解析結果を使います。オーバーライドの候補だけでは実行時の呼び出し先を特定できません。`flow` が追跡できる値の受け渡しには制限があり、別名を見落とす場合があります。Clang を使う `explore` や `trace` では `--configuration` で解析構成を指定できます。`#ID` はその解析結果内でのみ有効です。`unit` と `path` には `analyze` が返した `source` と `configuration` をそのまま渡してください。Windows でもパスの表記を変えないでください。

## Blueprint を調べる

`ucg blueprint "Content/MyActor.uasset"` は、信頼できるクック前の単体アセットを読み取ります。エディターの起動、プロジェクトのビルド、テキストの書き出しは不要です。対象はリトルエンディアン、256 MiB 以下で、パッケージ内の UE4 バージョンが 522、UE5 バージョンが 1004 または 1012〜1018 のファイルです。

`call_nodes` は `K2Node_CallFunction`、CallParentFunction、CallArrayFunction、CallFunctionOnMember、Message、PromotableOperator から型を確認して読み取った `FunctionReference` です。保存時のクラスは `node_class`、パッケージの依存情報は `function_imports`、読み取れなかったノードは `skipped` を確認してください。結果が空でも参照の不存在は断定できません。他の派生ノード、実行時の経路、独自の保存形式、クック済みコンテナーは対象外です。

ブラウザーと MCP の呼び出し結果の `resolution` は、最新の Clang 解析で静的な対象が一意なら `static`、名前の一致や仮想呼び出しなら `candidate`、解決できない場合は `unresolved` です。ビルド設定を変えた場合は再解析してください。実行時の接続を保証するものではありません。

## 信頼できるソースの Clang 解析

`indirect_candidates` には、再代入されない関数ポインター、メンバーポインター、条件分岐から追跡できた候補の宣言 ID が入ります。これらの候補は静的な呼び出し経路には含めません。仮想呼び出しの対象を Clang が静的に特定できた場合は `dispatch_target` に記録します。参照引数への書き込みは、固定されたローカルポインターを経由する場合も追跡します。再代入可能なポインターに到達すると追跡を止めます。古い解析結果には再解析が必要です。

```powershell
& $ucg --db $db discover C:\Work\Game\Source\Game\Example.cpp --target UnrealEditor
& $ucg --db $db analyze game C:\Work\Game\Source\Game\Example.cpp --auto --engine-root C:\UE_5.9
& $ucg --db $db analyze-project game --target UnrealEditor --build-config Development --plan
& $ucg --db $db analyze-project game --target UnrealEditor --build-config Development --limit 2
& $ucg --db $db analyze-project game --target UnrealEditor --build-config Development --share-pch
& $ucg --db $db watch game --analyze --target UnrealEditor --build-config Development --once
```

`analyze-project` または `watch --analyze` に `--share-pch` を付けると、同一バッチで引数が一致する翻訳単位の間で、UBT が最初に強制インクルードするヘッダーを共有します。内蔵 Clang が一時的な PCH を生成し、再利用前に入力を再確認します。MSVC の PCH は読み込みません。結果の `pch` には `built`、`reused`、`cached`、`no_forced_include`、`fallback` などが入ります。生成や検証に失敗すると元のテキストインクルードで解析します。小規模なバッチでは生成コストが上回る場合があります。メインファイルや時刻などで動作が変わるヘッダーでは通常解析を使ってください。

`--engine-root` または `UCG_ENGINE_ROOT` でエンジンのインストール先を指定します。自動選択では直接のソースと生成された Unity ビルドの構成ファイルを調べます。単一ファイルの場合、`--response FILE` で `--auto` の候補を絞り込むか、エンジンのルートを明示して信頼できる MSVC 応答ファイルを変換できます。Clang に渡す追加引数は `--` の後に指定してください。解析構成の識別子には作業フォルダー、引数、Unity ラッパーが反映されます。

プロジェクト解析では索引中の `.cpp` と対応する `.cpp.obj.rsp` を探します。コマンドが成功しても個々のファイルでは `missing`、`ambiguous`、`skipped`、`partial`、`failed` などが返る場合があります。`--limit` はキャッシュの再利用も含め、パス順に選んだファイルの件数を制限します。省略すると全件が対象です。完全な解析結果があり、記録済み入力のハッシュが一致するときだけ再利用します。新規ヘッダーの追加などでインクルードの探索環境が変わった場合は索引を再構築し、再解析してください。

## リフレクション宣言の照合

`ucg check-reflection LABEL Type::Function PATH.gen.cpp` に現在の `UFUNCTION` 宣言1件と、対応する `MODULE/UHT` 配下の生成ファイルを指定します。登録、定義、ヘッダー、対応候補の行番号が返ります。モジュールとインクルード先を確認し、生成物が古い場合は通常のビルドで再生成してください。

`--blueprint-text PATH` は、UTF-8 で書き出したノードテキストの `FunctionReference` 行を調べ、スクリプトモジュール、クラス、メンバーが明記されている参照を照合します。このオプションではバイナリ、自己参照、動的なバインド、実行時の対象は確認できません。対応するバイナリ資産には `blueprint` コマンドを使います。どちらのコマンドもエディターや UHT を実行しません。

## Windows DLL のインポートを確認する

`ucg check-imports Consumer.dll Provider.dll` に信頼できる x64 ビルド成果物を渡します。提供側のファイル名は元のままにしてください。両 DLL を実行せずに、遅延インポートを含む名前付きインポートを提供側のエクスポート表と照合します。`missing`、`same_machine`、`forwarded`、`ordinals` を確認してください。直接依存が見つからない場合は別途報告します。転送エクスポートや序数のみの参照は未検証です。名前の一致だけでは ABI 互換性、実行時の読み込み、リンクの成功は保証できません。

## 標準入出力を使う MCP

`mcp-config` はクライアント設定を出力します。`mcp` は改行区切りの JSON-RPC で動作します（プロトコル 2025-06-18）。調査を短い一括問い合わせに限定する場合は `mcp --inspect-only --brief` を使います。対応する設定は `mcp-config --brief` で生成できます。MCP ツールは Clang を起動しません。

下の問い合わせ例では事前に `game`、比較には同じ DB に `old` と `new` を登録してください。設定のうち Codex 用は TOML 文字列、ほかの2つは JSON オブジェクトです。最初の代入を実行した後、利用するクライアントの行を選んでください。

```powershell
$config = & $ucg --db $db mcp-config --brief | ConvertFrom-Json
$config.codex
$config.claude | ConvertTo-Json -Depth 8
$config.antigravity | ConvertTo-Json -Depth 8
```

すべての読み取り専用ツールを使う場合は `mcp-config` の `--brief` を外します。`query`、`compare`、`explore`、`trace`、`unit`、`path` の引数名は表にある大文字の名前を小文字にしたものです。`inspect` には以下のように引数を1つのオブジェクトにまとめて渡します。

```json
{"items":[{"label":"game","name":"Actor::Run"},{"label":"game","name":"Run","calls":true},{"label":"old","against":"new","name":"Actor::Run"}]}
```

1項目に `calls` と `against` は同時に指定できません。呼び出しは名前の一致から探し、利用できる Clang の根拠を添えます。上限を超えた場合はラベルごとに最大8件の抜粋です。項目に `"source":true` を付けると、ハッシュが一致した呼び出し式や短い関数定義（UTF-8 で512バイト以内）の原文を取得できます。`calls` も指定した場合、一意の短い定義が `definition_candidate` として付くことがあります。これは独立した候補で、実行先の確定を意味しません。古い索引は更新してください。シグネチャしか得られない場合はファイルを確認してください。原文の取得により、コードがモデル提供者に送られることがあります。ファイル番号は0から始まります。`file_root` がある場合、`files` 内のパスの先頭に付けてください。簡潔な結果にはシグネチャの要約や、ハッシュを照合したソースが含まれることがあります。要約時も `fallback`、鮮度、構文回復、曖昧さの情報を残し、根拠が不足していれば該当ファイルをローカルで確認してください。

## ホストアプリに GUI を埋め込む

```text
bin\ucg-desktop.exe --embed --db "C:\Work\game.db" --label game
```

パネルごとに標準入出力をパイプに接続したプロセスを1つ起動します。信頼できる DB の絶対パスと既存のラベルを指定します。ブラウザーも待ち受けポートも開きません。索引にあるソースや紐付けたエンジンの情報を取得できるため、ワークスペースの閲覧権限があるクライアントだけを接続してください。プロセス、認証情報、DB の対応表、索引更新はホスト側で管理します。

通信は UTF-8 の1行1 JSON、行末は LF です。最初に `{type:"ready",version:1,label,html}` を読み、版とラベルを照合します。標準エラーは分離します。HTML を読み込む前に sandbox を設定します。指定フレームのオリジンが不透明なため、最初のポート転送だけで送信先にワイルドカードを使います。`allow-same-origin` の追加やホストへの HTML の直接挿入は避けてください。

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

例の `container` と検証済みの `ready`、2つの関数はホストが用意します。`relay` は `{type:"request",id,command}` を順に専用プロセスへ転送し、対応する `{type:"result",id,data}` を `data.error` も含めて60秒以内に返します。入力は LF 込みで1行32,768バイトまでです。パスやコードを含むため通信内容はログに残さないでください。対応する操作は init、search、neighbors、preview、pair、reference、clear、check です。履歴はメモリ内のみです。索引の管理はパネル外で行います。

`initialized` の後、名前または完全な参照を指定して `open` を送ります。`selected` はプレビューの変化を通知し、選択解除時の参照は null です。利用者が明示的に共有を操作したときだけ、ソースのハッシュを再照合して `share` を送ります。`appendDraft` は未送信の下書きに追記する関数です。参照には版、ラベル、索引元、相対パス、行・列、ハッシュ、種別、名前、検索条件、利用可能なシグネチャや解決状態、接続先の情報が入ります。行と列は1始まりです。再表示には参照全体を渡し、`rejected` の場合は先頭候補で代用しないでください。終了時はポートと標準入力を閉じ、未処理の要求を破棄します。ワークスペース切替時やプロセス障害時には新しいパネルとセッションを作ります。

## 困ったときは

| 症状 | 確認すること |
| --- | --- |
| GUI と CLI の結果が違う | ブラウザーの DB パスとラベルを `ucg --db PATH list` の出力と照合します。 |
| 結果が古い | 対象ラベルを更新し、`doctor` を実行してから必要な Clang 解析をやり直します。 |
| ビルド入力が見つからない、候補が複数ある | 対象のエンジン、ターゲット、ビルド構成で `discover` と `analyze-project --plan` を確認し、不足するファイルを通常の UE ビルドで再生成します。 |
| エディターが開かない | インストール先や URL の関連付けを確認し、必要に応じて **パスをコピー** から手動で開きます。 |
| 言語設定が戻る | `%USERPROFILE%\.unrealcodegraph` の書き込み権限を確認します。GUI は `ui-language` に `en` または `ja` を保存します。 |

## バージョンと DB の更新

CLI バージョンは Cargo.toml に従います。0.x ではマイナーリリースで JSON や保存形式が変わる場合があります。SQLite キャッシュのアプリケーション ID は 0x55434731、保存形式はバージョン1です。識別情報のない既知の旧形式は更新時に識別情報を付与し、未知の形式は拒否します。

索引は再生成できるキャッシュです。更新時には監視プロセスと MCP サーバーを停止し、新規 DB にエンジン、依存プロジェクトの順に索引を作成します。Clang 解析をやり直してクライアントの設定を更新してください。`doctor` と代表的な検索が通るまで旧バイナリと旧 DB をセットで保管します。異なるバージョンで同じ DB を同時に使わないでください。元に戻す場合は旧版の組み合わせに切り替えます。バージョン間の移行や、上書き更新した DB の復元は保証されません。
