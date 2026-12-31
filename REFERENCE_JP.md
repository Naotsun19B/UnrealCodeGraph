# CLI・MCP リファレンス

[使い始める](README_JP.md) · [English](REFERENCE.md) · **日本語**

以下の表では `.\bin\ucg.exe` を省略して `ucg` と表記しています。ZIP の展開先で PowerShell を開き、ブラウザーと同じ DB を指定して実行してください。あらかじめ[サンプル](README_JP.md)を索引化しておくか、`$db` に既存の DB パスを設定します。

```powershell
$ucg = (Resolve-Path .\bin\ucg.exe).Path
$db = "$env:USERPROFILE\.unrealcodegraph\workspace.db"
& $ucg --db $db list
```

基本形は `ucg --db PATH COMMAND` です。`--db` を省略した場合、CLI は作業フォルダーの `ucg.db` を使用します。常駐させるプロセスには絶対パスを指定してください。各コマンドの結果は標準出力へ JSON 形式で出力され、`--progress` を付けると進捗が標準エラー出力に表示されます。オプションの詳細は `ucg COMMAND --help` で確認し、表中の大文字プレースホルダーは手元の値に置き換えてください。

## ローカル索引の管理

| コマンド | 処理内容 |
| --- | --- |
| `setup LABEL [INPUT] [--engine LABEL]` | プロジェクトまたはプラグインを1件検出し、索引を作成する |
| `index LABEL SOURCE [--engine LABEL]` | ファイル、フォルダー、エンジン、記述ファイルから索引を作成・更新する |
| `discover [INPUT]` | 記述ファイル、エンジンのインストール先、生成済み応答ファイルを検出する |
| `list` | 登録済みのルート、共有エンジン、ディスク使用量を一覧表示する |
| `doctor LABEL` | 索引の鮮度、解析範囲、ローカル環境を診断する |
| `watch LABEL [--interval SECONDS] [--once]` | 変更を監視して自動更新する（既定は30秒間隔） |
| `rebuild LABEL` | 登録済みの設定を使って強制的に再索引する |
| `remove LABEL --confirm` | 指定ラベルのローカル索引を削除する |

長時間かかる処理を安全に中断したい場合は、`--cancel-file PATH` を付けて起動し、指定したパスにファイルを作成すると次のチェックポイントで停止します。構文索引の更新はロールバックされますが、バッチ解析は翻訳単位ごとにコミットするため、途中で中止しても完了分の結果は残ります。保守コマンドを実行する前に、ほかの書き込みプロセスは停止してください。

## 検索と調査

| コマンド | 得られる情報 |
| --- | --- |
| `query LABEL NAME` | 宣言、呼び出し、依存関係 |
| `compare LEFT RIGHT NAME` | 両バージョン間の差分とそれぞれの根拠 |
| `inspect ITEM...` | 1〜12個の JSON オブジェクトを指定順で一括調査した結果 |
| `unit LABEL SOURCE CONFIGURATION` | キャッシュ済みの翻訳単位解析結果 |
| `path LABEL SOURCE CONFIGURATION FROM TO` | 1つの翻訳単位内での静的な呼び出し経路 |
| `trace LABEL FROM TO` | 解析済みソースをまたぐ静的な呼び出し経路 |
| `explore LABEL MODE NAME` | モード別の詳細調査結果 |

`explore old,new history Type::Method` のようにラベルをカンマ区切りで渡すと、指定順に履歴を比較できます。`related` はデリゲート操作などの構文上の関係、`reflection` は命名規則に基づくリフレクション宣言と C++ 実装の対応を調べます。`dependencies` はモジュールの依存規則を列挙し、`Editor` や `Game` に関する一部の単純な条件分岐を判別できます（任意の C# 式の評価には対応していません）。

`symbol`、`impact`、`flow`、`overrides` は Clang の解析結果を使用します。オーバーライド候補だけでは実行時の呼び出し先を特定できません。また、`flow` が追跡できる値の受け渡しには制限があり、別名（エイリアス）を見落とすことがあります。Clang を使う `explore` や `trace` では、`--configuration` で解析構成の識別子を指定できます。`#ID` はそのレポート内でのみ有効です。`unit` と `path` には `analyze` が返した `source` と `configuration` をそのまま渡してください。Windows 環境でもパスの大文字・小文字や表記を変更しないでください。

## 索引を凍結して比較する

開発版（v0.2.0 ZIP の後）で利用できます。変更前に「管理」から「索引を凍結」を選び、変更後に元のラベルを更新します。「比較」で凍結したラベルを左、更新したラベルを右に指定し、修飾名を検索してください。変更前と変更後の呼び出しグラフが左右に並びます。

```powershell
& $ucg --db $db freeze game game@before
# After editing the source
& $ucg --db $db rebuild game
& $ucg --db $db compare game@before game Run
```

- 同じ DB に索引行を複製します。ソース本文は保存しません。元ファイルが変わると古い抜粋は表示できません。エンジンを参照する場合は `game@before@engine` も作成するため、追加のディスク容量が必要です。不要になったらゲーム側、エンジン側の順に削除できます。凍結ラベルは更新・watch・再解析を拒否します。凍結を認識しない旧版でこの DB に書き込まないでください。
- `compare` の `graph_diff` は、CLI の `graph-diff` と通常の読み取り専用 MCP ツール `graph_diff`（引数 `left`、`right`、`name`）でも取得できます。inspect 専用構成では使えません。
- `symbol`、`callers`、`callees`、`related` は追加、右側で見つからない、共通、同名候補に分かれます。呼び出し回数ではなく直接の相手を数え、同名のオーバーロードの関係はまとめて表示します。名前の一致だけでは実行時の呼び出しを証明できません。
- 各側の `mode` は対象宣言に利用できた解析、`fallback` は構文情報への依存や取得範囲の制約を示します。宣言・呼び出し元の照会は各256件までです。`truncated`、`mode_mismatch`、`path_changed` に注意してください。検索範囲内に見つからなくても API の削除とは断定できません。

メンバー呼び出しの受け手の型が不明な場合は、同じ呼び出し元にほかの裏付けがない限り、同名候補に残します。

左右のグラフは行の並びをそろえています。破線の空き枠は、その行に対応する項目がないことを表します。`+` は追加、`−` は右側で見つからない名前、`?` は同名候補です。同じ行に並んだ同名候補は、対応が確定したものではありません。型では基底型を左、派生型を右に表示します。項目を押すとそのシンボルを中心に比較し直します。「共通の項目も表示」を外すと変化だけに絞れます。グラフに描くのは各列60行までで、すべての項目と件数は下の「変更の一覧」で確認できます。

## Blueprint を調べる

`ucg blueprint "Content/MyActor.uasset"` は、信頼できるクック前の単体エディターアセットを読み取ります。エディターの起動、プロジェクトのビルド、テキスト書き出しは不要です。対象はリトルエンディアン・256 MiB 以下で、パッケージ内の UE4 バージョンが 522、または UE5 バージョンが 1004 もしくは 1012〜1018 のファイルです。

`call_nodes` には、`K2Node_CallFunction`、`CallParentFunction`、`CallArrayFunction`、`CallFunctionOnMember`、`Message`、`PromotableOperator` の各ノードから型を確認して抽出した `FunctionReference` が入ります。シリアライズ時のクラス名は `node_class`、パッケージの依存情報は `function_imports`、読み取れなかったノードは `skipped` を確認してください。結果が空でも参照が存在しないとは断定できません。その他の派生ノード、実行時の経路、独自のシリアライズ形式、クック済みコンテナーは対象外です。

ブラウザーおよび MCP の呼び出し結果に付く `resolution` は、最新の Clang 解析で静的な呼び出し先が一意に定まる場合は `static`、名前一致や静的型が既知の仮想呼び出しの場合は `candidate`、解決できない場合は `unresolved` になります。ビルド設定を変更した場合は再解析してください。実行時のディスパッチ先は保証されません。

## 信頼できるソースの Clang 解析

同じディレクトリに個別の応答ファイルと、対象を含むことを確認した Unity の応答ファイルが1件ずつある場合、自動選択では同時にコンパイルされるソースの影響を保つため Unity を優先します。個別の設定は `--auto --response FILE` で指定できます。Unity の候補が複数ある場合やビルド先が異なる場合は自動選択しません。

UE 5.9 の MSVC 応答ファイルを使う場合、Clang の invalid constexpr 診断を警告として記録します。エラーに戻す場合は末尾に `-- -Werror=invalid-constexpr` を指定します。

PCH を生成または再利用した場合、翻訳単位の `diagnostics` の先頭から `prefix_diagnostics` 件はヘッダー生成時の診断です。複数の翻訳単位で同じ診断が繰り返されます。マクロのトークン結合により `spelling` が `generated: true` でパスが空の場合は、展開位置を参照してください。

Clang 解析では、再代入されない関数ポインター、メンバーポインター、条件分岐から追跡できた候補の宣言 ID を `indirect_candidates` として出力します（これらは静的な呼び出し経路のエッジには含まれません）。仮想呼び出しの対象を Clang が静的に特定（devirtualize）できた場合は、`dispatch_target` に記録されます。参照引数への書き込みは、固定されたローカルポインター経由であれば追跡しますが、再代入可能なポインターに到達した時点で追跡を止めます。既存の解析結果にこれらの項目を反映するには再解析が必要です。

```powershell
& $ucg --db $db discover C:\Work\Game\Source\Game\Example.cpp --target UnrealEditor
& $ucg --db $db analyze game C:\Work\Game\Source\Game\Example.cpp --auto --engine-root C:\UE_5.9
& $ucg --db $db analyze-project game --target UnrealEditor --build-config Development --plan
& $ucg --db $db analyze-project game --target UnrealEditor --build-config Development --limit 2
& $ucg --db $db analyze-project game --target UnrealEditor --build-config Development --share-pch
& $ucg --db $db watch game --analyze --target UnrealEditor --build-config Development --once
```

`analyze-project` や `watch --analyze` に `--share-pch` を付けると、同一バッチ内で引数が一致する翻訳単位の間で、UBT が最初に強制インクルードするヘッダーを共有します。内蔵 Clang が独自の一時プリフィックスを生成し（MSVC の PCH は読み込みません）、再利用前に入力内容を再検証します。結果の `pch` には `built`、`reused`、`cached`、`no_forced_include`、`fallback` が入ります。生成や検証に失敗した場合は、元のテキストインクルードで解析します。小規模なバッチでは生成コストが上回ることがあるほか、メインファイルや時刻など実行時の状況で挙動が変わるヘッダーには通常解析を使ってください。

エンジンのインストール先は `--engine-root` または `UCG_ENGINE_ROOT` で指定します。自動選択では直接のソースファイルと、生成された Unity ビルドの構成ファイルの両方を探索します。単一ファイルの場合は、`--response FILE` で `--auto` の候補を絞り込むか、エンジンルートを明示して信頼できる MSVC 応答ファイルを変換できます。Clang へ渡す追加オプションは `--` の後に記述してください。解析構成の識別子には作業フォルダー、オプション、Unity ラッパーが反映されます。

プロジェクト解析では、索引内の `.cpp` と対応する `.cpp.obj.rsp` を突き合わせます。コマンド全体が成功しても、個別のファイルでは `missing`、`ambiguous`、`skipped`、`partial`、`failed` となる場合があるため、各ステータスを確認してください。`--limit` はキャッシュの再利用分も含めてパス順に処理件数を制限します（省略すると全件処理）。キャッシュの再利用は、完全な解析結果が存在し、記録済み入力のハッシュがすべて一致する場合に限られます。新規ヘッダーの追加などでインクルード探索環境が変わった場合は、索引を再構築してから再解析してください。

## リフレクション宣言の照合

`ucg check-reflection LABEL Type::Function PATH.gen.cpp` に、最新の `UFUNCTION` 宣言1件と、`MODULE/UHT` 配下の対応する生成ファイルを指定します。登録・定義・ヘッダー・リンク候補の行番号が返されます。モジュールとインクルードパスを確認したうえで参照し、生成物が古い可能性がある場合は通常のビルドで再生成してください。

オプションの `--blueprint-text PATH` を付けると、UTF-8 で書き出したノードテキストの `FunctionReference` 行を検査し、スクリプトモジュール・クラス・メンバーが明記された参照を照合します。このオプションではバイナリアセット、自己参照、動的バインド、実行時の呼び出し先は確認できません。対応するバイナリアセットには `blueprint` コマンドを使用してください。どちらのコマンドもエディターや UHT を起動しません。

## Windows DLL のインポートを確認する

`ucg check-imports Consumer.dll Provider.dll` に信頼できる x64 ビルド成果物を指定します（提供側のファイル名は元のままにしてください）。どちらのバイナリも実行せずに、遅延インポートを含む名前付きインポートを提供側のエクスポート表と照合します。出力の `missing`、`same_machine`、`forwarded`、`ordinals` を確認してください。直接依存が見つからない場合は別途報告されます。転送エクスポートや序数のみの参照は未検証であり、名前の一致だけでは ABI 互換性・実行時の読み込み・リンク成功は保証できません。

## 標準入出力を使う MCP

`mcp-config` はクライアント設定を出力し、`mcp` は改行区切りの JSON-RPC サーバー（プロトコル `2025-06-18`）として動作します。調査を簡潔な一括問い合わせに限定したい場合は `mcp --inspect-only --brief` を使い、対応する設定は `mcp-config --brief` で生成できます。MCP ツールから Clang が起動されることはありません。

以下の例を実行する前に `game` を索引化してください（比較する場合は同じ DB に `old` と `new` の両方を登録します）。Codex 用のエントリは TOML 文字列、ほかの2つは JSON オブジェクトです。最初の代入を実行した後、利用するクライアントの行だけを実行してください。

```powershell
$config = & $ucg --db $db mcp-config --brief | ConvertFrom-Json
$config.codex
$config.claude | ConvertTo-Json -Depth 8
$config.antigravity | ConvertTo-Json -Depth 8
```

すべての読み取り専用ツールを公開したい場合は、`mcp-config` から `--brief` を外します。`query`、`compare`、`explore`、`trace`、`unit`、`path` の引数名は、上記の表にある大文字プレースホルダーを小文字にしたものです。`inspect` には次のように引数を1つのオブジェクトにまとめて渡します。

```json
{"items":[{"label":"game","name":"Actor::Run"},{"label":"game","name":"Run","calls":true},{"label":"old","against":"new","name":"Actor::Run"}]}
```

1項目につき `calls` と `against` のどちらか一方のみ指定できます。`calls` は名前一致から候補を探し、利用可能な Clang の根拠を添えて返します。上限に達した場合はラベルごとに最大8件までの抜粋となり、網羅性は保証されません。

`Audio::Mixer::Open` のような修飾名を `calls` に指定すると、完全一致、`Mixer::Open`、同じブロックで型が明示されたローカル変数の型名が一致する呼び出しの順に優先します。各順位では異なる表記を先に表示します。`receiver_type` は構文上の手掛かりで、実行時の呼び出し先やオーバーロードは確定できません。

関数の定義を探すときは `definition: true` を確認してください。宣言だけでも `fallback: false` になることがあります。古い索引には `index` を再実行して変更を反映してください。

再解析後の修飾名検索では、構文上の抜粋に加えて Clang の索引からも候補を取得し、鮮度を確認できた静的な完全一致を優先します。取得件数には上限があり、空きがあれば別の型の呼び出しも表示されます。`clang.name` を確認してください。スマートポインターの `operator->` とメソッドは、両方のトークン位置と宣言名が一致した場合に区別します。

項目に `"source":true` を付けると、ハッシュ検証済みの呼び出し式や短い関数定義（UTF-8 で512バイト以内）の原文を取得できます。`calls` と併用した場合、一意の短い定義が `definition_candidate` として付くことがあります。これは独立した根拠であり、実行時の呼び出し先を確定するものではありません。定義範囲を取得するには古い索引を更新し、シグネチャしか得られない場合は元のソースファイルを直接確認してください。原文の取得により、ソースコードがモデル提供者へ送信される場合があります。

ファイル番号は0始まりです。`file_root` が含まれる場合は、`files` 内の各パスの先頭に付けて解決してください。簡潔な応答にはシグネチャの要約やハッシュ照合済みのソース抜粋が含まれることがあります。結果を要約する際も `fallback`、鮮度、構文回復、曖昧さの情報を落とさずに残し、根拠が不足している場合はローカルの該当ファイルを確認してください。

## 探索履歴と引用リンク

単体版で Windows ユーザー、DB、索引ルート、ラベルごとに記録と埋め込み閲覧を設定します。
閲覧を許可すると、その登録先の閲覧者全員がセッション名、ID、照会内容の要約を読めます。
保存先は `%USERPROFILE%\.unrealcodegraph\*.activity.db` です。ソース抜粋やリクエスト全文は
記録しません。名称にも機密情報が含まれる場合があります。有効化以降が対象で、書き込み競合時などは記録が抜ける場合があります。
記録停止後も保存済みの内容は残ります。

初期値は14日、1,000件（1〜90日、10〜5,000件の範囲で設定可能）です。期限を過ぎると表示から外れ、次の記録時や設定更新時に削除されます。
直近200件と各照会の先頭8候補までを表示します。再生は現在のグラフで名前が一致するノードに順番を付けます。
過去のソースは復元しません。時間と応答テキストの UTF-8 バイト数は絞り込み後のバッチごとに一度だけ数えます。
モデルのトークン消費量は計測しません。

表示名は `UCG_SESSION_NAME` です。グループ化には `UCG_SESSION_ID`、`PASEO_AGENT_ID`、
`CODEX_THREAD_ID`、`CLAUDE_CODE_SESSION_ID` の順で最初に取得できた値を使い、未指定なら接続単位にします。
セッションごとに MCP プロセスを分けてください。

引用が必要なときは `inspect` に `{"items":[{"label":"game","name":"Run","link":true}]}` を渡します。
各候補の `link` を同じラベルの `name` に入れて再照会できます。リンク入力時は `calls` と `against` を省略します。
開発版の関数・型リンクは位置に加え、パスに依存しない `identity` を持ちます。まず位置が一致すれば `resolution=exact` です。外れた場合は修飾名と構文上のシグネチャの指紋を使い、両側で取得できれば Clang の USR と canonical 型を優先します。一意に一致すれば `moved` となり、0始まりの `linked_match` が該当行を示します。同名候補は `candidates` として選択を保留し、見つからない場合は `not_found` と `status=missing_reference` を返します。旧形式や呼び出し箇所のリンクは位置照合のみです。

新しい関数リンクは宣言と定義を区別します。位置が変わったときに、実装へのリンクがヘッダーの宣言に切り替わることや、その逆を防ぎます。

- `ucg://v1/symbol?label=game&name=Run&mode=declarations` は現在の索引を検索します。
  モードは `declarations`、`calls`、GUI 専用の `related` です。位置固定時はファイルの BLAKE3
  `hash` と1始まりの `line`、`column` を付けます。返却範囲内の候補だけが照合対象です。
- `ucg://v1/activity?label=game&id=42&batch=10-20-3` は GUI の表示範囲内にあるローカルの履歴を開きます。
  対象 DB とラベルを選んで検索欄に貼り付けてください。OS 全体の URL プロトコルハンドラーは登録せず、ネットワーク接続も不要です（外部アプリから生の `ucg://` リンクを開いても UnrealCodeGraph は起動しません）。
  対象 DB の選択はホスト側の責任であり、リンク自体には閲覧権限がありません。

## ホストアプリに GUI を埋め込む

独自 UI を使う場合は `--embed` の子プロセスに `UCG_EMBED_DATA_ONLY=1` を設定します。
バージョン1の ready 応答には HTML の代わりに `dataOnly: true` が入り（`{"type":"ready","version":1,"label":"game","dataOnly":true}`）、同じ固定ラベルの
JSON 要求を標準入出力で利用できます。要求を送る前に `version === 1`、`label`、`dataOnly === true` を検証してください。旧版が返す HTML は実行せず破棄してください。接続前にバイナリを確認する場合は `ucg --version` に加え、`Cargo.toml` の版表記が同じ開発版を区別するときは SHA-256 ハッシュも照合してください。

```text
bin\ucg-desktop.exe --embed --db "C:\Work\game.db" --label game
```

パネルごとに標準入出力をリダイレクトしたプロセスを1つ起動し、信頼できる DB の絶対パスと既存のラベルを指定します。このモードではブラウザーも待ち受けポートも開きません。索引内のファイルや紐付けられたエンジンを参照できるため、そのワークスペースの閲覧権限を持つクライアントだけを接続してください。プロセス管理、認証情報、DB の対応付け、索引の更新はすべてホスト側で行います。

通信には UTF-8 の JSON を用い、LF 区切りの1行につき1オブジェクトを送受信します。最初に `{type:"ready",version:1,label,html}` を読み込み、バージョンとラベルを検証してください。標準エラー出力は分離します。返された HTML を読み込む前に必ず `sandbox` 属性を設定してください。対象フレームは不透明なオリジンを持つため、最初のポート転送時のみ送信先にワイルドカードを使用します。`allow-same-origin` の追加や、ホストページへの HTML の直接挿入は行わないでください。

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

上記の例では、信頼できる `container`、検証済みの `ready` メッセージ、および2つのホスト側コールバックを前提としています。`relay` は `{type:"request",id,command}` をそのまま順番どおりプロセスへ転送し（入力は LF 込みで1行32,768バイト以内）、対応する `{type:"result",id,data}` を `data.error` も含めて60秒以内に返すよう実装してください。パスやソースコードが含まれるため、通信内容はログに残さないでください。
固定ラベル API が受け付ける操作は `init`、`search`、`neighbors`、`preview`、`pair`、`reference`、`clear`、`check` と読み取り専用の `activity` です。
パネルの検索履歴はメモリ内に保持します。`activitySession` 通知を使う場合は現在のワークスペースに属するエージェントであることをホスト側で検証してください。

`initialized` の受信後、シンボル名または完全な参照を指定して `open` を送信します。`selected` はプレビューの切り替えを通知し、選択解除時は参照が `null` になります。利用者が明示的に共有操作を行ったときだけ、ソースのハッシュを再照合したうえで `share` が送られます。`appendDraft` は未送信の下書きへ追記する処理として実装してください。

バージョン付きの参照には、`label`、`origin`、相対パス、行・列（1始まり）、ハッシュ、種別、名前、検索条件、および利用可能なシグネチャ・解決状態・呼び出し先のメタデータが含まれます。結果を再表示するときは参照全体を渡し、`rejected` が返った場合に先頭候補で代用しないでください。終了時はポートと標準入力を閉じて未処理の要求を破棄し、ワークスペース切替時やプロセス障害時には新しいパネルとセッションを作成します。

## 困ったときは

| 症状 | 確認すること |
| --- | --- |
| GUI と CLI の結果が一致しない | ブラウザーの DB パスとラベルを `ucg --db PATH list` の出力と照合してください。 |
| 結果が古い | 対象ラベルを更新して `doctor` を実行し、必要な Clang 解析をやり直してください。 |
| ビルド入力が見つからない、または候補が複数ある | 対象のエンジン・ターゲット・ビルド構成で `discover` と `analyze-project --plan` を確認し、不足するファイルは通常の UE ビルドで再生成してください。 |
| エディターが開かない | インストール先や URL ハンドラーを確認し、必要に応じて **パスをコピー** から手動で開いてください。 |
| 言語設定が元に戻る | `%USERPROFILE%\.unrealcodegraph` への書き込み権限を確認してください。GUI は `ui-language` に `en` または `ja` を保存します。 |

## バージョンと DB の更新

CLI のバージョンは `Cargo.toml` に従います。`0.x` の間は、マイナーリリースで JSON スキーマや保存形式が変更されることがあります。`master` の開発版には、`Cargo.toml` の版番号を上げる前の段階でも新機能（オプトインの MCP 探索履歴、`ucg://` 引用、`UCG_EMBED_DATA_ONLY=1` など）が含まれるため、公開済み `v0.1.0` ZIP と開発版を区別するときは `--version` だけでなく SHA-256 ハッシュも照合してください。

SQLite キャッシュのアプリケーション ID は `0x55434731`、保存形式はバージョン `1` です。識別情報を持たない既知の旧形式は更新時に識別情報を付与し、未知の形式は拒否します。`v0.1.0` 相当の DB（構文リビジョン `14`、`call_sites` テーブルなし）での検証では、`doctor`・`query`・`inspect` の読み取りはそのまま動作しますが、`index` を実行すると対象ラベルの構文リビジョンが `14` から `15` へ更新され、保存済みの Clang 解析結果（`units`）はクリアされます。`analyze` または `analyze-project` を再実行すると Clang 解析結果が再構築され、修飾名の呼び出しサンプリングに使う `call_sites` テーブルが作成されます。

索引はいつでも再生成できるキャッシュとして扱ってください。新しいバージョンへ切り替える際は、監視プロセスと MCP サーバーを停止し、新規 DB にエンジン・依存プロジェクトの順で索引を作成してから、Clang 解析の再実行とクライアント設定の更新を行ってください。`doctor` と代表的な検索が通るまで、旧バイナリと旧 DB をセットで保管しておくことをおすすめします。異なるバージョンから同じ DB に同時アクセスしないでください。元に戻す場合は旧版の組み合わせへ切り替えます。バージョン間の移行や、上書き更新した DB のロールバックは保証されません。
