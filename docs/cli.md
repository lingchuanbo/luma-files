# CLI — `noh`

> Status: Draft (P2 で `rm` / `restore` / `trash` / `shim` / `doctor` を実装、以降コマンドを追加)
> Related: [`ROADMAP.md`](./ROADMAP.md), [`explorer-essentials.md`](./explorer-essentials.md), [`architecture.md`](./architecture.md), [`logging.md`](./logging.md)

`noh` (crate としては `nohrs-cli`) は nohrs の**ターミナル側の入口**です。GUI (`nohrs` バイナリ) と同じファイル操作
(`nohrs-services::fs`) をシェルから使えるようにするもので、gpui に依存しないため
`default-members` に含まれ Linux CI でもビルド・テストされます。

| コマンド | 役割 |
|---------|------|
| [`noh rm`](#1-noh-rm) | 既定でゴミ箱へ送る削除。標準 `rm` の手前に置ける |
| [`noh restore`](#2-noh-restore) | ゴミ箱から元の場所へ戻す |
| [`noh trash list` / `purge` / `empty`](#3-noh-trash) | ゴミ箱の一覧・個別完全削除・全消去 |
| [`noh shim`](#4-noh-shim) | `rm` を乗っ取る symlink の設置・解除 |
| [`noh doctor`](#5-noh-doctor) | 設置状態と依存物の診断 |
| [`noh log`](#6-noh-log) | ローリングログの読み返し (`show` / `path` / `clear`) |
| [`noh completions`](#7-noh-completions) | シェル補完スクリプト |
| [`noh plugin probe`](#8-noh-plugin) | Total Commander プラグインをブリッジプロセスに読み込ませ、フィールドと値を表示 (Windows のみ) |
| [`noh plugin view`](#8-noh-plugin) | ビューアープラグイン (WLX) の窓をブリッジプロセス内に開いてファイルを表示 (Windows のみ) |
| [`noh plugin fs`](#8-noh-plugin) | ファイルシステムプラグイン (WFX) をブリッジプロセスに読み込み、ルート名とディレクトリ一覧を表示 (Windows のみ) |
| [`noh plugin new`](#83-noh-plugin-new--wasm-プラグインの雛形を作る-p4) | WASM ネイティブプラグインの雛形を組み込みの Rust content / viewer / fs テンプレートから作る (P4、全プラットフォーム) |
| [`noh plugin build`](#84-noh-plugin-build--wasm-プラグインをビルドする) | WASM プラグインを `wasm32-wasip2` 向けにビルドし `dist/<id>.wasm` にコピーする (P4) |
| [`noh plugin test`](#85-noh-plugin-test--ビルドしたコンテントプラグインを試す) | ビルドした WASM コンテントプラグインをホストで読み込み、検出文字列・フィールド・値を表示する (P4) |
| [`noh plugin dev`](#86-noh-plugin-dev) | ビルドして `plugins.toml` の `[[wasm]]` に登録（content 列/F3 は再起動なしで再ビルドを拾う。fs ルートは再起動が必要） |
| [`noh plugin pack`](#87-noh-plugin-pack--lfp-パッケージを作る) | ビルドして `plugin.toml` / `component.wasm` などを `<id>-<version>.lfp` (zip) にまとめる (P4) |
| [`noh plugin install`](#88-noh-plugin-install--lfp-パッケージをインストールする検証署名信頼--https-urlリポジトリ) | `.lfp` をローカル / HTTPS URL / リポジトリ (`--repo`) から plugins フォルダーに展開し `plugins.toml` の `[[wasm]]` に登録する (P4、content / viewer / fs; P5-a-2 で URL/リポジトリ対応) |
| [`noh plugin test-view`](#89-noh-plugin-test-view--wasm-ビューアープラグインを試す) | ビルドした WASM ビューアープラグインをホストで読み込み、描画結果 (テキスト/画像/表/ページ) を表示する (P4) |
| [`noh plugin test-fs`](#810-noh-plugin-test-fs--wasm-ファイルシステムプラグインを試す) | ビルドした WASM ファイルシステムプラグインをホストで読み込み、root 名・capabilities・一覧・open/preview/icon を表示する (P4 スライス) |

---

## 1. `noh rm`

標準の `rm(1)` の**手前に置く**ことを目的とした削除コマンドです。既定では対象を OS のゴミ箱へ
移動し、`--permanent` を付けたときだけ本当に削除します。GUI 側の Delete / Delete Permanently
([`explorer-essentials.md` §1.1](./explorer-essentials.md)) と同じ実装を共有します。

### 1.1 インストール (標準 `rm` の手前に置く)

`PATH` 上で `/bin/rm` より先に来る場所へ `rm` という名前の symlink を張ります。手で `ln -sf` する
代わりに [`noh shim install`](#4-noh-shim) を使ってください (既存の実ファイルを絶対に壊さないため)。

```sh
cargo build --release -p nohrs-cli
./target/release/noh shim install rm     # 既定の設置先は ~/.local/bin
export PATH="$HOME/.local/bin:$PATH"     # /bin より先に来ていること
noh doctor                               # 効いているか確認
```

argv[0] が `rm` (Windows では `rm.exe`) のときは全引数を `rm` サブコマンドのものとして解釈するため、
`rm -rf build/` のような既存のコマンドライン・シェルスクリプトがそのまま通り、削除物はゴミ箱に入ります。
symlink を使わない場合は `noh rm ...` と明示的に呼べます。

### 1.2 フラグ

| フラグ | 動作 |
|--------|------|
| `-r`, `-R`, `--recursive` | ディレクトリを中身ごと削除する (これが無いとディレクトリは拒否) |
| `-d`, `--dir` | 空のディレクトリも削除対象にする (中身があれば拒否) |
| `-f`, `--force` | 存在しない対象を無視し、確認もしない。**`--permanent` は含意しない** |
| `-i`, `--interactive` | 対象ごとに確認する (`--force` があるとそちらが優先) |
| `-v`, `--verbose` | 処理した対象を stdout に出力する (`trashed <path>` / `deleted <path>`) |
| `-P`, `--permanent`, `--no-trash` | ゴミ箱を経由せず完全に削除する。**元に戻せない** |
| `--` | 以降を `-` で始まる名前のファイルとして扱う |

`-f` を「完全削除」にしない点が設計の要です。既存スクリプトの `rm -rf` はそのままゴミ箱行きになり、
本当に消したいときだけ `--permanent` を明示します。

### 1.3 安全策と終了コード

- `.` / `..` で終わるオペランド、およびルートディレクトリは拒否します (POSIX `rm` と同じ)。
- symlink はリンク自体を対象にし、リンク先はたどりません (`-r` も不要)。
- 失敗した対象があっても残りの処理は続行し、終了コードは 1 になります。全て成功なら 0。
- オペランドが 1 つも無い場合はエラー (終了コード 1)。ただし `-f` 付きなら POSIX どおり黙って 0。

---

## 2. `noh restore`

ゴミ箱の中身を**元の場所へ戻します**。オペランドを付けなければ**直近に捨てた 1 件**が戻るので、
やってしまった直後は `noh restore` だけで済みます。

```sh
noh rm notes.txt
noh restore                    # 直近の 1 件
noh restore notes.txt          # 名前で指定 (パスでも可)
noh restore --all              # ゴミ箱の中身すべて
noh restore --since 2h --all   # 直近 2 時間に捨てたものすべて
```

| フラグ | 動作 |
|--------|------|
| `--all` | 一致するもの全部。オペランドが無ければゴミ箱全体 |
| `--since <DURATION>` | この期間内に捨てたものだけを対象にする (`45s` `30m` `12h` `7d` `2w`) |
| `-i`, `--interactive` | 1 件ずつ確認する |
| `-f`, `--force` | 一致するものが無くてもエラーにしない |

オペランドは**元のパス**か、区切りを含まない**ファイル名**で一致します
(`noh restore notes.txt` で、どのディレクトリから消したかを打ち直さずに済みます)。
同じ名前が複数ある場合は既定で最新の 1 件を戻し、他にもあることを stderr で知らせます。

### 2.1 戻せない場合

- **元の場所が埋まっている**とき、上書きはせずエラーにします (`something else is at the original
  location; move it aside first`)。退避してから戻してください。判定は事前チェックだけに頼らず、
  移動そのものが `RENAME_NOREPLACE` (Linux) / `RENAME_EXCL` (macOS) 付きの `rename` なので、
  チェックと移動の**間に**現れたファイルも上書きされません。フラグを受け付けない
  ファイルシステムでは copy + delete に落ちますが、そこでも `create_new` /
  `create_dir` / `symlink` で先に名前を確保するので上書きは起きません
  (シンボリックリンクとパーミッションもそのまま引き継ぎます)。
- 元のディレクトリが既に無い場合は**作り直してから**戻します。
- 完全削除 (`noh rm --permanent`、`noh trash purge`) したものは戻せません。

---

## 3. `noh trash`

```sh
noh trash list                      # 新しい順に一覧
noh trash list -l                   # file / dir の別も表示
noh trash list --json               # 1 行 1 オブジェクトの JSON
noh trash list --older-than 30d     # 30 日より前に捨てたものだけ

noh trash purge notes.txt           # 個別に完全削除 (確認あり)
noh trash purge --all -f            # 全部、確認なし
noh trash purge --older-than 30d -f # 古いものだけ掃除
noh trash empty                     # purge --all と同じ
```

一覧の時刻は**相対表記** (`just now`, `3h ago`, `2d ago`) です。ローカルタイムゾーンの解決を
避けるためで、正確な時刻が要るときは `--json` の `deleted_at_unix` を使ってください。

`purge` と `empty` は**元に戻せない**ので、既定で 1 件ずつ確認します。`-f` / `--force` で確認を
省略できます。オペランドも `--all` も `--older-than` も無い `purge` は、事故防止のためエラーです。

なお Linux / Windows では一覧が OS のゴミ箱全体を指すため (§9.2)、`--all` は**他のアプリが
捨てたものも**完全削除します。ゴミ箱を空にするとはそういうことですが、意識しておいてください。

---

## 4. `noh shim`

`noh` を標準コマンドの手前に置く symlink を管理します。手作業の `ln -sf` と違い、**実ファイルは
`--force` を付けても絶対に置き換えません**し、`uninstall` は「自分を指す symlink」であることを
確認してからでないと消しません (`noh shim uninstall rm` が `/bin/rm` を消すことはありません)。

```sh
noh shim install            # noh が代行できるコマンド全部 (今は rm)
noh shim install rm --dir ~/bin
noh shim status             # 何が入っていて、PATH で勝てているか
noh shim uninstall rm
```

| フラグ | 動作 |
|--------|------|
| `--dir <DIR>` | 設置先 (既定: `~/.local/bin`) |
| `-f`, `--force` | 別のプログラムを指す**symlink** なら置き換える (実ファイルは対象外) |

設置後に `PATH` 上でまだ標準コマンドの方が先に見つかる場合は、その旨を stderr で警告します。
Windows は symlink に権限が要るため未対応です (バイナリのあるディレクトリを `PATH` に足してください)。

---

## 5. `noh doctor`

`rm` を乗っ取る以上、設定ミスが**静かに**効かなくなるのが一番まずいので、その確認用です。

```console
$ noh doctor
ok    binary  /Users/me/.local/bin/noh
ok    shim    `rm` runs /Users/me/.local/bin/rm (this binary)
ok    trash   /Users/me/.Trash (no OS trash index here, so restores use the nohrs ledger)
ok    ledger  /Users/me/.local/share/nohrs/db.sqlite (12 items recorded)
ok    config  /Users/me/.config/nohrs/config.toml
```

`warn` は助言 (終了コード 0)、`error` は壊れている状態 (終了コード 1) です。

---

## 6. `noh log`

nohrs が自分について記録したものを読み返します。GUI は stderr の行き先が無いので、CLI と GUI は
共通のローリングファイル (`$XDG_STATE_HOME/nohrs/logs/`) に JSON Lines で追記しており、
このコマンドがその読み手です。詳細は [`logging.md`](./logging.md)。

| コマンド | 動作 |
|---------|------|
| `noh log show [-n N]` | 直近 N 件 (既定 50) を整形して出力 |
| `noh log show --ops` | **完了した操作だけ**を、所要時間つきで出力 |
| `noh log show --json` | 生の JSON Lines をそのまま出力 (`jq` に流す用) |
| `noh log path` | ログディレクトリと現存するファイルを出力 |
| `noh log clear [--force]` | ログを空にする。`--force` 無しでは件数を報告するだけ |

`--ops` の出力は「何がどれだけかかったか」の一覧です。

```
14:22:47  fs.trash                      696µs path=/work/notes.txt
14:22:49  search.query                 12.2ms query=report scope=Home
```

計測対象は `#[tracing::instrument(target = "nohrs::op", …)]` の付いた操作すべてで、
ファイル操作・ディレクトリ一覧・検索・インデックス作成が既に含まれます。新しい操作を
一覧に載せるには属性を 1 つ足すだけです ([`logging.md`](./logging.md) §2)。

ログファイルが 1 つも無い場合 (初回起動直後など) はその旨を報告し、終了コードは 0 です。
`--json` のときだけは何も出しません — `jq` に流す先で散文の 1 行はパースエラーになるためで、
「レコードが無い」の JSON Lines での綴りは空のストリームです。

`noh log` は**ログの読み手なので、自分ではログを書きません**。`clear --force` が GUI の開いている
ファイルを unlink せず truncate する理由と併せて [`logging.md`](./logging.md) §3 に書きました。
記録されるものとその置き場所の権限は同 §1.1 です。

---

## 7. `noh completions`

```sh
noh completions zsh  > ~/.zfunc/_noh
noh completions bash > ~/.local/share/bash-completion/completions/noh
noh completions fish > ~/.config/fish/completions/noh.fish
```

---

## 8. `noh plugin`

**Windows のみ**。Total Commander のコンテントプラグイン (`.wdx64`) を、ホスト (将来 GUI が使う経路) と
同じ経路で読み込み、それが何を返すかを端末に表示します。「同じ経路」というのが要点で、プラグインは
`noh` のプロセスには読み込まれません。別プロセスのブリッジプログラム `luma-tcbridge.exe` が読み込み、
名前付きパイプ越しに問い合わせます ([`LumaPlugin-设计与边界约定.md`](./LumaPlugin-设计与边界约定.md) §5)。
プラグインが落ちても落ちるのはブリッジプロセスだけです。

§8.3 以降の WASM ネイティブプラグイン用のコマンド (`new` / `build` / `test` / `dev`) は
Total Commander プラグインとは別系統で、全プラットフォームで使えます (P4)。

```sh
# ブリッジプログラムは default-members に含まれないので、併せてビルドする
cargo build --release -p nohrs-cli -p nohrs-tcbridge
noh plugin probe "C:\TotalCmd\plugins\FileSize.wdx64" --file note.txt --kill-bridge
```

リリースのパッケージング (`release.yml`) はまだ `luma-tcbridge.exe` を同梱しておらず、これは P0 の
開発ビルドで使うものです。

| オプション | 動作 |
|-----------|------|
| `--file <FILE>` | 各フィールドの値をこのファイルについて問い合わせる。単位のあるフィールドは単位ごとに |
| `--bridge <EXE>` | `noh` の隣に無いブリッジプログラムを指す (開発時)。環境変数 `LUMAFILES_TC_BRIDGE` でも可 |
| `--ini-dir <DIR>` | プラグインに設定ファイルの場所として伝えるフォルダー。プラグインには `<DIR>\wincmd.ini` が設定ファイル (`DefaultIniName`) として渡り、`<DIR>` が無ければ作る。既定は設定フォルダーの `plugins\tc` |
| `--kill-bridge` | 読み込み後にブリッジプロセスを終了させ、次の問い合わせで新しいプロセスが立ち上がる所を見せる |

出力は 1 行 1 項目で、順に次のとおりです。`plugin    <DLL のフルパス>`、`built for x64` (ビルド対象)、
`loaded    in <N> ms` (読み込みにかかった時間)、`bridge    pid <N>, ready` (ブリッジプロセスの id と状態)、
`settings  <DIR>` (設定フォルダー)、`detect    <検出文字列>`、`fields    <件数>`、そしてフィールドごとに
1 行 (`index name kind units/choices flags`) です。選択肢のあるフィールドは単位の代わりに選択肢を `|` で
並べ、フラグには編集可 (`edit`)・検索可・既定の並び順 (`descending`)・代替 (`instead of …`) などが付きます。

`--file` があれば、その後に `values of <file>` と、フィールドごとに 1 行の値が続きます。単位のある
フィールドは単位ごとに ` ; <単位名>: <値>` の形で並びます。時間のかかる値は `delayed -> 3` のように、
速い問い合わせへの答えと、時間をかけて聞き直した答えの両方を並べます。日時のフィールドは UTC で示します。

`--kill-bridge` はフィールドの一覧の後、`--file` の値より前に働きます。
`ended     pid <N> (exit code: …), as if it had crashed` (終了コードは Windows の `ExitStatus` の表示)、
続いて `bridge    none; ended unexpectedly 1 time`、そして新しいブリッジでの
`restarted pid <NEW> in place of pid <OLD>, in <X> ms, with <N> fields again` が出ます
(`--file` の値は新しいブリッジから取ります)。

終了コードは、プラグインを読み込めて、`--file` があればすべてのフィールドの値を得られたとき 0、それ以外は
1 です。32 ビットのプラグイン、コンテントプラグインではない DLL、ブリッジプログラムが見つからない場合、
読み込みに失敗した場合などは、拒否された時点までの出力 (読み込み前なら `plugin`、PE ヘッダを読めていれば
`built for` まで) の最後に `refused   <理由>` の行が出て終わります。読み込みは通っても、値が 1 つでも
エラー (`error: …`) として返った場合は 1 になります。

`--kill-bridge` での終了は、本物のクラッシュと同じ道を通すためクラッシュとして数えられます。クラッシュは
ホストのプロセスごとに数えるので、`noh plugin probe` は 1 回実行するたびに新しいホストが立ち、1 回の
実行での kill は `ended unexpectedly 1 time` になります。10 分間に 3 回でプラグインが無効になる規則は
ホストのセッション状態の話で、ホストのテストで確認しています。CLI を 3 回実行して到達するものでは
ありません。

`--ini-dir` の既定は設定フォルダーの `plugins\tc` です。`<DIR>` が無ければ作りますが、`wincmd.ini`
自体は作りません。プラグイン自身はその中にだけ設定を書くべきですが、それはプラグインの作り手に依存します。

### 8.1 `noh plugin view` — ビューアープラグイン (WLX) の窓を開く

**Windows のみ / P2 の最初の一歩**。Total Commander のビューアープラグイン (`.wlx64`) をブリッジプロセスに
読み込み、ブリッジプロセスが持つトップレベルウィンドウにファイルを表示させます (設計 §9.1)。プラグインの窓は
そのブリッジの窓の子で、`ListLoadW` は窓を作ったスレッドで呼ばれます。まだ LumaFiles の gpui 画面には
組み込んでおらず、窓が開いて表示され、閉じられることを確かめるためのコマンドです。

```sh
cargo build -p nohrs-cli -p nohrs-tcbridge
noh plugin view "C:\TotalCmd\plugins\slister\slister.wlx64" --file manual.pdf --seconds 8
noh plugin view "C:\TotalCmd\plugins\DirSizeCalc Charts\DirSizeCalcCharts.wlx64" --file D:\some\folder --seconds 8
```

| オプション | 動作 |
|-----------|------|
| `--file <FILE>` | 表示するファイルまたはフォルダー (必須) |
| `--seconds <N>` | 窓を開いたままにする秒数。既定は 6。0 なら開いてすぐ閉じる。途中で窓の × を押して閉じてもよい |
| `--owner <HWND>` | 窓のオーナーにするウィンドウ (10 進の HWND)。あればその中央に置き、上に留まる |
| `--bridge <EXE>` / `--ini-dir <DIR>` | `probe` と同じ |
| `--dark` | `lcp_darkmode` フラグを付けて開く |

出力は `plugin`、`built for x64`、`file`、`loaded    in <N> ms`、`bridge    pid <N>, ready`、`settings`、
`detect    <検出文字列>`、`window    opened "<title>" (hwnd <N>), for <N> s`、`window    closed` の順です。
プラグインが読み込めない、または `ListLoadW` が窓を返さないときは `refused   <理由>` を出して終了コード 1 に
なります。ANSI の `ListLoad` しか持たない古い WLX は `ListLoadW` が無いので断ります (Unicode 関数のみ呼ぶ、§5.7)。
`ListLoadNextW` / `ListSearchTextW` / `ListSendCommand` (次のファイル、検索、コピー・全選択) はまだ CLI からは
使えず、F3 ウィンドウへの組み込みも次の段階です。

### 8.2 `noh plugin fs` — ファイルシステムプラグイン (WFX) のディレクトリを一覧する

**Windows のみ / P3-a**。Total Commander のファイルシステムプラグイン (`.wfx64`) をブリッジプロセスに
読み込み、`FsInitW` で初期化して `FsGetDefRootName` のルート名と `FsFindFirstW` / `FsFindNextW` /
`FsFindClose` による 1 ディレクトリの一覧を表示します (設計 §8)。まだ主画面 (サイドバーや `\\\根名\…` の
パス、ファイル操作) には組み込んでいません。

```sh
cargo build -p nohrs-cli -p nohrs-tcbridge
noh plugin fs "C:\TotalCmd\plugins\Uninstaller64\Uninstaller64.wfx64"
noh plugin fs "C:\TotalCmd\plugins\webdav\davplug.wfx64" --dir "\Quick connection"
```

| オプション | 動作 |
|-----------|------|
| `--dir <PATH>` | プラグイン内のディレクトリ。`\` がルート (既定)、`\Sub` がサブディレクトリ。ルート名はパスに含めない (SDK の仕様) |
| `--bridge <EXE>` / `--ini-dir <DIR>` | `probe` / `view` と同じ |

出力は `plugin`、`built for x64`、`listing "\\"`、`loaded    in <N> ms`、`bridge    pid <N>, ready`、
`settings`、`root      <ルート名>`、`entries   <件数>`、各項目 (`dir` / `file`、サイズ、名前) の順です。
32 ビットのプラグインや WFX の関数を持たない DLL は `refused <理由>` で断ります。`FsFindFirstW` が
30 秒答えないときはブリッジだけを終了して `refused` を出します (例: 接続ダイアログを要求する
WebDAV の `Quick connection` は、まだ資格情報 UI が無いため失敗します)。

### 8.3 `noh plugin new` — WASM プラグインの雛形を作る (P4)

P4 では **Rust のコンテント / ビューアー / ファイルシステムプラグインテンプレート**を同梱します。

```sh
noh plugin new linecount                               # ./linecount/ に作成 (content)
noh plugin new myviewer --kind viewer                  # ビューアープラグイン
noh plugin new linecount --dir plugins --kind content --lang rust
```

| オプション | 動作 |
|-----------|------|
| `NAME` | プラグイン名 = ディレクトリ名 = マニフェストの `id`。`[a-z0-9_]{1,32}` |
| `--kind content\|viewer\|fs` | 作る種類。既定は `content` |
| `--lang rust` | テンプレートの言語。P4 は `rust` のみ |
| `--dir <DIR>` | 親ディレクトリ。既定はカレントディレクトリ。`<DIR>/<NAME>/` が既にあれば上書きせず拒否 |

生成物は `plugin.toml` (`id` = `name` = `NAME`、`version = "0.1.0"`、`api = "0.2"`、`kinds = ["content"]`、
説明・作者、コメントアウトした `[content] detect` の例)、`Cargo.toml` (`cdylib`、`wit-bindgen = "0.57"`、
release は `opt-level = "s"`、親ワークスペースに属さないための `[workspace]`)、
`wit/lumafiles-plugin.wit` (ホストと共有する WIT をそのまま埋め込み)、`src/lib.rs` (行数を数える
コンテントプラグイン)、`samples/hello.txt` (5 行、`Lines` は 5)、`README.md`、`.gitignore`
(`/target`、`/dist`) です。テンプレートは `noh` に埋め込まれており、リポジトリの外でも動きます。

`--kind viewer` では `plugin.toml` が `kinds = ["viewer"]` と `[viewer] use_in = ["viewer", "quick_view"]` を持ち、
`src/lib.rs` は `viewer-plugin` world を実装して `.txt`/`.log`/`.md` を等幅・行番号付きのテキスト文書として返します
(最大 500 行 / 4 MiB、残りは `… (truncated)`)。他のファイル (`Cargo.toml`、WIT、`samples/hello.txt`、`.gitignore`) は共通です。

`--kind fs` では `plugin.toml` が `kinds = ["fs"]` と `[fs] root_name = "<NAME> FS"` を持ち、`src/lib.rs` は
`fs-plugin` world を実装した小さな読み取り専用仮想ファイルシステム (`\` に `docs`/`readme.txt`/`logo.bin`、`\docs` に
`guide.txt`/`notes.md`、`listing.next` はバッチ返却、`execute` は open/properties、`preview` 2×2、`icon` 1×1) です。

出力は `created   <作ったディレクトリ>`、`files     <生成したファイル>`、`template  rust content|viewer|fs (plugin API 0.2)`、
`next      cd "<DIR>"` / `noh plugin build` / `noh plugin test --file samples/hello.txt` (viewer では `noh plugin test-view --file samples/hello.txt`、fs では `noh plugin test-fs --path '\'`) です。

### 8.4 `noh plugin build` — WASM プラグインをビルドする

```sh
noh plugin build                       # カレントディレクトリ
noh plugin build plugins/linecount     # プラグインディレクトリを指定
```

プラグインディレクトリで `cargo build --target wasm32-wasip2 --release` を実行し (Cargo の標準出力・
標準エラーはそのまま継承)、`target/wasm32-wasip2/release/<パッケージ名>.wasm` を
`<dir>/dist/<id>.wasm` にコピーします。Cargo の成果物名に合わせて `-` は `_` に正規化し、
`plugin.toml` の `id` と Cargo のパッケージ名が違う場合は `Cargo.toml` の `[package] name` を使います。
`rustup target add wasm32-wasip2` が事前に必要です。

出力は `plugin    <id> <version>`、`dir       <DIR>`、`building  cargo build --target wasm32-wasip2 --release`、
(Cargo の出力)、`built     <release の wasm>`、`dist      <dist の wasm> (<N> bytes)`、`next      …`。
Cargo が失敗した場合はその終了コードをそのまま返し、`failed    cargo build <status>` を出します。

### 8.5 `noh plugin test` — ビルドしたコンテントプラグインを試す

```sh
noh plugin test --file plugins/linecount/samples/hello.txt --dir plugins/linecount
noh plugin test --file note.txt --wasm path/to/component.wasm
```

| オプション | 動作 |
|-----------|------|
| `--file <FILE>` | 必須。各フィールドの値をこのファイルについて表示する |
| `--dir <DIR>` | プラグインディレクトリ (`plugin.toml` がある所)。既定はカレントディレクトリ |
| `--wasm <WASM>` | 読み込むコンポーネントを明示 (カレントディレクトリからの相対パス可)。無ければ `<dir>/dist/<id>.wasm`、次に `<dir>/target/wasm32-wasip2/release/<パッケージ名>.wasm` |

`nohrs-plugin-host` でコンポーネントを読み込み、`plugin`、`manifest`、`wasm`、`file`、`data`、`cache`、
`detect    <検出文字列>` (`[content] detect` があればそれを優先)、`fields    <件数>`、フィールドごとに
`field     <index>` と `name` / `kind` / `units` / `choices` / `flags` / `sort`、`value   <値>` を表示します
(一覧が空なら `(none)`、フラグは `editable` / `slow` / `on-demand`)。
値はまず速い呼び出し (`allow-slow=false`) で問い合わせ、`slow` / `on demand` が返ったら
`allow-slow=true` で問い直して `slow -> 5` のように両方を並べます。
データとキャッシュは `<dir>/target/verify/p4-data/<id>/{data,cache}` に置き、実際の設定フォルダーには
触れません。読み込めない・値を得られない (`unsupported`、`slow` のまま、エラー) 場合は終了コード 1 です。
各ゲスト呼び出しには **10 秒の epoch ウォッチドッグ**（`HostOptions::DEFAULT_CALL_TIMEOUT`）が付きます。ループするプラグインでは値が `value   error: plugin timed out: …` になり、後続フィールドは `an earlier call was interrupted by the watchdog…` で即失敗し、終了コード 1（プロセス全体は後始末込みで十数秒）。

### 8.6 `noh plugin dev`

`noh plugin dev [DIR] [--plugins-file FILE]` は content / viewer プラグインを `noh plugin build` と同じ手順でビルドし、
そのディレクトリを `plugins.toml` の `[[wasm]]` に登録します (`path` は絶対パス、同じ id があれば更新して
`enabled = true`)。既存の `[[content]]` / `[[viewer]]` / `[[fs]]` / `[[wasm]]` は保持します。
`--plugins-file` を省略すると現在のプロファイルの `plugins.toml` に書き込みます。
content / viewer 以外の kind や読み込めないマニフェストは `refused   …` で終了コード 1、ビルド失敗は Cargo の終了コードを返します。
`registered <id> -> <dir> in <file>` と `note      content columns and F3 viewers pick up rebuilds; a new plugin shows up on the next column refresh, F3 or settings visit; WASM fs roots still need an app restart` を表示します。
`noh plugin dev` の後、**content 列と F3 ビューアーは LumaFiles を再起動せずに再ビルドを拾います**:
列の取得と F3 は毎回 `plugins.toml` を読み、`dist/<id>.wasm` の mtime/サイズが変われば
`wasm_content` のホストを開き直します（古いホストは shutdown、新しい `[[wasm]]` も次回の列更新/F3/設定画面に入ると現れます）。
WASM fs ルートはルート一覧をキャッシュしているため、設定の保存またはアプリ再起動が必要です。


### 8.7 `noh plugin pack` — `.lfp` パッケージを作る（P4.5-b: checksums + 署名）

`noh plugin pack [DIR] [--out DIR] [--no-build] [--sign PRIVATE_KEY]` はプラグインをビルド (既定。`--no-build` なら既存の
`dist/<id>.wasm` を使用) し、`<out>/<id>-<version>.lfp` (zip、既定の `<out>` はカレントディレクトリ) を書きます。
パッケージ内容: `plugin.toml`、`component.wasm` (= `dist/<id>.wasm`)、存在すれば `README.md` / `LICENSE` /
`icon.png` / `i18n/*.toml`、**常に `META-INF/checksums.sha256`**（全 payload の SHA-256、アーカイブ名順の規範形式）、
`--sign` 指定時は **`META-INF/signature.ed25519`**（`lumafiles-lfp-v1\0 || checksums.sha256` への Ed25519 署名）と
`META-INF/signer.pub`（64 hex 公開鍵）。
出力: `packed    <path> (<size> bytes)`、`entries   ...`、`checksums <N> files -> META-INF/checksums.sha256`、
`unsigned  no publisher signature (pass --sign <PRIVATE_KEY> to sign)` または `signed    <full fingerprint> (Ed25519; v1)`。
マニフェストやビルドが失敗すれば終了コード 1、`dist/<id>.wasm` が無ければ `refused` で終了コード 1 です。
旧形式（`META-INF` なし）の `.lfp` は引き続き検証で `Unsigned` として扱われます。

### 8.8 `noh plugin install` — `.lfp` パッケージをインストールする（検証・署名・信頼 / HTTPS URL・リポジトリ）

`noh plugin install <FILE_OR_ID> [--repo NAME] [--install-dir DIR] [--plugins-file FILE] [--require-signature] [--trusted-key PUBLIC_KEY]... [--config-dir DIR]`
はパッケージを**検証してから** `<install-dir>/<id>/` に展開し（`plugin.toml`、`dist/<id>.wasm`、README/LICENSE/icon/i18n、`META-INF` は展開しない、既存 id は置き換え）、
`plugins.toml` の `[[wasm]]` に絶対パスの `path` と `enabled = true` を登録します。

- **入力（P5-a-2）**: 位置引数は次の 3 通り。① ローカルの `.lfp` ファイル、② `https://` URL（`://` を含む文字列は URL として扱う）、③ `--repo <NAME>` 指定時はそのリポジトリの `index.toml` にある**プラグイン id**。`--repo` とパス/URL の併用は拒否されます（`--repo <NAME> looks up a plugin by id in the repository; pass a plugin id (not a package path or URL)`）。ローカルパスの場合は従来どおり（`download` 行なし）。
- **HTTPS ダウンロード（P5-a-2）**: リモートは **`https://` のみ**（`http://`・`ftp://`・`file://`・相対 URL は `refused   only https:// URLs are supported for remote downloads` で curl を起動せず exit 1）。URL は 4096 文字以内、ホスト必須、`user:pass@` 認証情報・空白/制御文字・バックスラッシュ・不正ポート（0/65535 超/非数字）を拒否。ダウンロードは**システムの `curl`** を固定引数（`--proto =https --proto-redir =https --tlsv1.2 --fail --location --silent --show-error --globoff --max-time N --max-filesize N --output <tmp> --url <url>`）で実行し、既定で **128 MiB / 120 秒**が上限（TLS 証明書検証・CA・リダイレクトは curl に委譲、リダイレクトは HTTPS のみ）。OS の一時ディレクトリ配下の `noh-plugin-download-<pid>-…` に落とし、コマンド終了時に削除。失敗（curl 異常終了、404 など）・空ファイル・上限超過は `refused   download failed for <url>: …` 等で exit 1 となり、部分ファイルや一時ディレクトリは残しません。`curl` が見つからない場合は `refused   cannot download …: cannot start …; install curl or pass a local .lfp file`。テスト/特殊環境では環境変数 `NOHRS_CURL` で別の curl 互換プログラムを指定できます。成功時は検証の前に `download  <url> (N bytes)` を出力し、`package` 行も URL を表示します。`--require-signature` / `--trusted-key` はローカルと同じようにダウンロード後のパッケージへ適用されます。
- **リポジトリ指定（P5-a-2）**: `--repo <NAME>` は `<config>/plugins/repositories.toml` の設定と、そのリポジトリの `index.toml`（ローカルファイルまたは HTTPS URL；毎回新規に読み込み/ダウンロードしキャッシュしない）を使います。索引の仕様・`repo`/`search` コマンド・URL 解決規則は §8.14。`--repo` は id で索引を引き、パッケージ位置が HTTPS なら上記の方法でダウンロード、ローカルならその絶対パスを使います。出力は `repo      <name> <index source>`、`entry     <id> <version>  <解決後のパッケージ位置>`、必要なら `download  <url> (N bytes)` の後、索引に `sha256` があれば `sha256    <hex> (matches repository index)`、無ければ `warning   the repository index lists no sha256 for <id>; the package's own checksums and signature are still verified`。索引の `sha256` と不一致なら verify/unpack の前に `refused   the package for "<id>" from repository "<repo>" does not match the sha256 recorded in the index: expected …, got …; nothing was installed` で exit 1。索引は署名・認証されておらず、`sha256` は整合性確認のみで、パッケージ自身の checksums/署名検証は引き続き行われます。未知のリポジトリ・索引に無い id・存在しないローカルパッケージも `refused` exit 1（何もインストールしない）。索引の `sha256` は索引側の表示値であり、パッケージの `source`/登録表の `sha256` には実際に検証した `.lfp` のハッシュが入ります。

- **完全性**: `META-INF/checksums.sha256` と全 payload を照合。改ざん・欠落・余分なエントリ・不正なパス（絶対パス/`..`/ドライブ文字/バックスラッシュ）は `refused …` で終了コード 1、既存のインストールと `plugins.toml` は変更しません（staging + バックアップ交換）。
- **署名/信頼**: `<config>/trusted-keys.toml`（CLI と Settings が共用）に載る公開鍵の有効署名 → `signature valid: trusted "<name>" (<full fp>)`。署名は有効だが未信頼 → `signature valid: untrusted (<full fp>)` + warning。checksums のみ/旧 unsigned → warning。**既定では未署名・未信頼も警告付きでインストール可**（後方互換）；`--require-signature` は信頼済み有効署名を要求し、未署名/未信頼/不正署名を `refused …` exit 1 にします。`--trusted-key <PUBLIC_KEY>` は今回だけの一時信頼（ストアに書かない）。
- 既定の `<install-dir>` は現在のプロファイルの `<config>/plugins/wasm`、`--plugins-file` の既定は同 `plugins.toml`；`--config-dir` は既定のインストール先・`plugins.toml`・信頼ストア・相対パスの基準をまとめて切り替えます（テスト/ポータブル用）。
- 出力: ローカルは `package` から、リモートは `download  <url> (N bytes)`、`--repo` はさらに先頭に `repo`/`entry`（および索引 sha の `sha256` か warning）を出し、続いて `package   <パスまたは URL>`、`plugin …`、`checksums …`、`signature …`、warning、`installed <id> <version> -> <dir>`、`registered <id> in <file>`、`recorded  <id> in <registry>`（P5-a-1: `<install root>/installed.toml`）、`note      content columns and F3 viewers pick up the installed plugin on next use; WASM fs roots (and an already-open settings page) need a settings save or app restart`。
- **インストール登録（P5-a-1 / P5-a-2）**: 解包の前に `<install root>/installed.toml` を読み込んで検証し、壊れていれば何も変更せず `refused` exit 1。解包・`plugins.toml` 登録の後にメタデータ（`source` = ローカルなら絶対 `.lfp` パス、HTTPS URL またはリポジトリの HTTPS パッケージなら**要求した URL**（最終リダイレクト先ではない）、`sha256` = 実際に検証・解包した `.lfp` ファイル自体の SHA-256、`signature` = 検証時の信頼状態、`installed_at`、`install_dir`）を記録します。メタデータ書き込みに失敗した場合は `refused   the plugin was unpacked and registered, but its metadata could not be recorded: …` で exit 1。同じ id の再インストールは新規インストール扱いで、以前の `previous` が指すロールバック地点（`<id>.prev`）を破棄します。登録表・各コマンドの詳細は §8.12–§8.13。
- `--config-dir` / `--plugins-file` / `--install-dir` を分ければ実プロファイルに触れずに試せます。

### 8.9 `noh plugin test-view` — WASM ビューアープラグインを試す


`noh plugin test-view --file <FILE> [--dir <DIR>] [--wasm <WASM>]` は `viewer-plugin` world のコンポーネントを
`nohrs_plugin_host::WasmViewer` で読み込み、`detect-string` と `open` の結果を表示します。
`plugin` / `manifest` / `wasm` / `file` / `detect` に続き、`document  text (...)`（本文を `  | ` 付きで行表示）、
`document  image WxH (... rgba bytes)`、`document  table N columns, M rows of T`、`document  paged ...` のいずれかを出力します。
`--dir` 既定はカレントディレクトリ、`--wasm` 既定は `noh plugin test` と同じ解決順 (`dist/<id>.wasm` → release ビルド)。
データ/キャッシュは `<dir>/target/verify/p4-data/<id>/{data,cache}`。viewer でないマニフェスト・ファイル不在・
ホストエラーは終了コード 1 です。例: `noh plugin test-view --dir plugins/textpeek --file plugins/textpeek/samples/hello.txt`。


### 8.10 `noh plugin test-fs` — WASM ファイルシステムプラグインを試す

`noh plugin test-fs [--dir <DIR>] [--wasm <WASM>] [--path <PATH>] [--max <N>] [--put <PATH> --input <FILE> [--overwrite]] [--get <PATH> [--out <FILE>]] [--offset <N>]`
は `fs-plugin` world のコンポーネントを `nohrs_plugin_host::WasmFsPlugin` で読み込み、`plugin` / `manifest` / `wasm` / `sockets` /
`root` / `caps`（`fs-capabilities` のうち立っているもの、例 `get, put, rename, copy-within, delete, make-dir, remove-dir, set-attrs, set-times, execute, resume, preview, icons`）/ `path` / `entries` を表示します。
`sockets` は `[permissions] sockets` が無ければ `sockets   (none)`、あれば正規化されたルールをカンマ区切りで表示します
（例: `sockets   127.0.0.1:2222, sftp.example.com:22, [::1]:*`）。
各エントリは `dir` または `file`、名前、サイズ、属性（`D` directory / `R` readonly / `H` hidden / `S` system /
`A` archive / `L` symlink / `X` executable、無ければ `-`）、modified 秒を表示します。
続けて一覧中の最初のファイルに `execute(path, Open)` を実行して結果を `open ... -> Done|OpenLocally|Navigate(...)`、
`preview` が画像を返せば `preview ... -> WxH (N rgba bytes)`、`icon(path, 16)` が返せば `icon ...` を表示します。

転送フラグ（WASI streams、P4-s）:
- `--put <PATH> --input <FILE> [--overwrite] [--offset N]`: **一覧表示の前に** `put-file` でアップロードする。
  `--overwrite` は offset 0 の既存ファイル置換を許可（無ければ `plugin-error::exists`）、`--offset > 0` は既存ファイルの
  offset 以降を置換（再開）。`put       <path> <- N bytes from <file>` を表示。
- `--get <PATH> [--out <FILE>] [--offset N]`: **一覧表示の後に** `get-file` でダウンロードする。`--out` があればそのファイルに
  書いて `out       <file> (N bytes)` を表示（無ければサイズのみ）。`get       <path> -> N bytes`。
- 1 回の `noh plugin test-fs` は 1 つの新しい guest インスタンスなので、アップロードした内容を一覧・ダウンロードで確認するには
  `--put` と `--get` を同じコマンドに指定する（例: `noh plugin test-fs --dir plugins/samplefs --put '\new.txt' --input samples/readme.txt --get '\new.txt' --path '\'`）。
- `--offset` は `--get`/`--put` 両方のバイト位置（再開）に使う。転送はホストのメモリに全体を載せるため **64 MiB 上限**。
- P4.5-c 以降、`--put`/`--get` は progress 付き API を使い、`put`/`get` 行の後に `progress  put \\big.bin: 129 reports, 2097152/2097152 bytes`（guest の `progress.report` 回数と累計/総バイト）を表示します。SampleFS は 16 KiB ごとに報告し、`false` を返されると中断、`put` は EOF+サイズ検証後にのみコミットします（キャンセルされた上書きは旧内容を保持）。
- **`[permissions] sockets`（P4.5-d）**: fs プラグインは manifest の `[permissions] sockets = ["host:port", ...]` でアウトバウンド TCP を許可できます。host は IPv4 リテラル / 角括弧付き IPv6 / 具体的な DNS 名 / `*`、port は `1..=65535` または `*` のみ。**`*.example.com:22` のようなドメイン名ワイルドカードは manifest 読み込み時に拒否**されます（`refused … is not a plugin directory: … permissions.sockets[i] …`）。省略・空リストは sockets 無効（TCP/UDP/名前解決すべて拒否）。具体的な DNS 名は `open` 時に一度だけ解決され（DNS 変更は再実行が必要）、解決失敗は ``error     invalid plugin manifest: invalid `permissions.sockets`: …`` で exit 1。接続時に許可済み IP:port への `TcpConnect` のみ通し、明示 bind/listen/accept・UDP・HTTP は使えません。詳細は [wasm-plugins.md](./wasm-plugins.md) §2.3/§10.1、[設計 §10 P4.5-d](./LumaPlugin-设计与边界约定.md)、[SDK §8](./LumaPlugin-SDK开发指南.md)。

`--path` 既定は `\`（root）、`--max` は `listing.next(max)` のバッチ上限（既定 8）。データ/キャッシュは
`<dir>/target/verify/p4-data/<id>/{data,cache}`。fs でないマニフェスト・不在ファイル・ホストエラーは終了コード 1 です。
例: `noh plugin test-fs --dir plugins/samplefs --path '\'`。

> P4-s/P4.5-c/P4.5-d 更新: fs 実装は `root-name` / `capabilities` / `listing.next` / `list` / `get-file` / `put-file` /
> `transfer-within` / `delete` / `make-dir` / `remove-dir` / `set-attrs` / `set-times` / `execute` / `disconnect` / `preview` /
> `icon` をサポートします。world `fs-plugin` の WASI インポートは `wasi:io/{error,poll,streams}`、`wasi:clocks/monotonic-clock`、
> `wasi:sockets/{network,instance-network,tcp,tcp-create-socket,ip-name-lookup}`（すべて `@0.2.0`、計 9 個）で、依存は
> `wit/deps/{io,clocks,sockets}.wit`（wasmtime-wasi 52 の WIT を 0.2.0 に合わせたもの）です。**sockets** は上記の
> `[permissions] sockets` で許可されたアウトバウンド TCP のみ利用可能（HTTP は未リンク、UDP は未インポート、bind/listen は拒否）。
> また WIT では `flags capabilities` と関数 `capabilities` の名前衝突を避けるため flags 型を `fs-capabilities`
> （ゲストでは `FsCapabilities`）、予約語の引数は `%from`/`%move` としています。
> **アプリのエクスプローラーは P4-t 以降 WASM fs ルートで読み書き・転送可能**（P4-s 時点の読み取り専用は解消済み。
> `set_attrs`/`set_times`/`execute(Properties)` の UI は未接続）。`[permissions] sockets` の構文・マッチング・制限は
> [wasm-plugins.md](./wasm-plugins.md) §2.3/§10.1 を参照。


### 8.11 `noh plugin keygen` / `verify` / `trust` / `untrust` / `keys` — 署名鍵と信頼ストア（P4.5-b）

```sh
noh plugin keygen [--out PRIVATE_KEY_FILE] [--force]
noh plugin verify <FILE.lfp> [--trusted-key PUBLIC_KEY]... [--config-dir DIR] [--require-signature]
noh plugin trust <PUBLIC_KEY> [--name NAME] [--config-dir DIR]
noh plugin untrust <FINGERPRINT|8桁以上の16進プレフィックス|NAME> [--config-dir DIR]
noh plugin keys [--config-dir DIR]
```

- `keygen`: Ed25519 鍵ペアを生成。秘密鍵は 32 バイトシードの 64 hex テキスト（`--out`、既定 `plugin-signing.key`、Unix 0600、Windows はユーザーディレクトリ ACL 依存）、公開鍵は `<out>.pub`（64 hex + 改行）。既存ファイルは `--force` なしで拒否。公開鍵 hex・フル指纹・アプリ表示用 16 hex・`trust`/`sign` の例を表示。
- 指纹 = `SHA-256(32 バイト公開鍵)` の小文字 hex（64 文字）。アプリ/Settings のメッセージでは先頭 16 hex の短縮形。
- `verify`: `package` / `plugin <id> <version> (api …; kinds: …)` / `checksums <N> files ok (META-INF/checksums.sha256)`（または `none (legacy package without META-INF)`）/ `signature valid: trusted "<name>" (<fp>)` | `signature valid: untrusted (<fp>)` | `signature none (checksums only: publisher not verified)` | `signature none (unsigned package: publisher not verified)` + 必要なら warning。不正なら `refused …` で exit 1。
- `trust`: 公開鍵ファイルを `<config>/trusted-keys.toml` に追加（`[[key]] name / public_key / fingerprint`）。`trusted <name> (<full fp>)`、`public key …`、`store …` を表示。`--name` 既定は公開鍵ファイル名 stem。`untrust` は指纹・8 桁以上の hex プレフィックス・名前で削除（曖昧/不明は exit 1）。`keys` は `store …`、`count N`、`key <full fp>  <name>`（空なら `keys      (none)`）。
- 既存の信頼ストアが壊れている/指纹が一致しない/重複している場合は **fail closed**（検証・インストール・信頼操作がエラー）。ストアが無ければ空として扱います。
- `--trusted-key <PUBLIC_KEY>` は一時的な信頼で、ストアには書きません。`--config-dir` はストアと既定インストール先を切り替えます（実プロファイルを触らないテストに便利）。
- 署名/信頼の制限: 失効・有効期限・鍵ローテーション・鍵サーバーは未実装。1 パッケージ 1 署名（Ed25519 のみ）、Windows Authenticode なし。旧 unsigned パッケージとの互換のため、checksums-only パッケージから `META-INF` を全て外すと legacy `Unsigned` に降格します（警告は残り、`--require-signature` では拒否）。署名付きパッケージから checksums を外すと `MissingCompanion` で拒否されます。
### 8.12 `noh plugin list` — インストール済みプラグインと登録表（P5-a-1）

```sh
noh plugin list [--config-dir DIR] [--install-dir DIR] [--plugins-file FILE]
```

`noh plugin install` / Settings の `.lfp` インストール / `update` / `rollback` が記録する**インストール登録表** `installed.toml` と `plugins.toml` を突き合わせ、管理対象プラグインを一覧します。

- **場所**: `<install root>/installed.toml`。既定の `<install root>` は現在のプロファイルの `<config>/plugins/wasm` なので、既定では `<config>/plugins/wasm/installed.toml`。`--install-dir DIR` を渡すと `<DIR>/installed.toml`（相対パスは絶対化）になり、プラグインディレクトリも同じ `<DIR>/<id>` に置かれます。`--plugins-file` の既定は `<config>/plugins.toml`、`--config-dir` は既定の `<config>`（インストール先・`plugins.toml`・`trusted-keys.toml`）をまとめて切り替えます。Settings のインストールは常に `<active config>/plugins/wasm/installed.toml` に書きます。
- **形式 v1**（TOML、メタデータのみ。payload や `plugins.toml` は別ファイル）:

  ```toml
  version = 1

  [[plugin]]
  id = "linecount"
  version = "0.2.0"
  source = 'D:\packages\linecount-0.2.0.lfp'   # CLI は絶対パスまたは https:// URL、Settings は settings:<絶対パス>
  sha256 = "<64 hex: インストールした .lfp ファイル自体の SHA-256>"  # 展開ディレクトリのハッシュではない
  signature = "trusted"                       # trusted | untrusted | checksums-only | unsigned
  fingerprint = "<64 hex>"                    # 署名付きのとき
  signer = "BoBO"                             # trusted のとき
  installed_at = 1767...                      # Unix 秒
  install_dir = 'D:\...\plugins\wasm\linecount'
  previous = { version = "0.1.0", sha256 = "<64 hex>", source = 'D:\packages\linecount-0.1.0.lfp', backup_dir = "linecount.prev", signature = "trusted", fingerprint = "<64 hex>", signer = "BoBO" }
  ```

  `signature` はインストール/更新/ロールバック時点の信頼状態のスナップショットで、`trusted`（信頼ストアの鍵による有効署名）、`untrusted`（有効署名だが鍵は未信頼）、`checksums-only`（checksum のみ）、`unsigned`（旧形式で `META-INF` なし）。`source` はインストール/更新時に使ったパッケージの出所で、ローカルなら絶対パス、HTTPS URL（直接指定またはリポジトリの HTTPS エントリ）なら要求した URL（最終リダイレクト先ではない）、Settings なら `settings:<絶対パス>`。`previous` は `noh plugin update` が成功したときだけ存在し、置き換えた版のメタデータ（`source` も含む）とバックアップディレクトリ `<id>.prev` を記録します（保存するロールバック地点は常に 1 つ）。
- **fail closed**: 登録表が存在しなければ空として扱います。存在するのに読めない・TOML が壊れている・`version` が 1 でない・必須項目が不正・id 重複などの場合は、`list` を含む全管理コマンド（`install` / `list` / `uninstall` / `update` / `rollback`）が変更前に `refused … installed registry …` で終了コード 1 になります。壊れた登録表を空として扱うことはありません。書き込みは同ディレクトリの一時ファイル + rename で原子的に行います。
- **インストールとの関係**: `noh plugin install` は展開前に登録表を検証し、成功後に `source`（絶対 `.lfp` パス、または HTTPS URL／リポジトリ経由の解決済みパッケージ位置）・`sha256`・`signature` 等を記録して `recorded  <id> in <registry>` を表示します（§8.8）。同じ id の再インストールは新規インストールで、以前の `previous` と `<id>.prev` を破棄します。Settings の `.lfp` インストールも `install_managed_package` 経由で `source = settings:<絶対 .lfp パス>` として記録します。逆に Settings の「移除」ボタンは `plugins.toml` の `[[wasm]]` を消すだけで、インストール先ディレクトリと登録表の記録は残ります（`list` では `unregistered managed`、掃除は CLI `uninstall`）。
- **出力**: 先頭に `root      <install root>`、`registry  <installed.toml のフルパス>`、`file      <plugins.toml のフルパス>`、`count     <行数>`。行はまず `plugins.toml` の `[[wasm]]` 順、続いて登録表だけに残る（`plugins.toml` に対応エントリがない）プラグインを登録順に並べます。各プラグインは次の形です。

  ```text
  # 登録表にも plugins.toml にもある管理対象
  plugin    linecount 0.2.0  enabled  managed
  path      D:\...\plugins\wasm\linecount
  source    D:\packages\linecount-0.2.0.lfp
  sha256    <64 hex>
  signature trusted "BoBO" (0123456789abcdef)
  previous  0.1.0 (backup linecount.prev)

  # plugins.toml にあるが登録表にない（dev ビルドや手動登録）
  plugin    devplug  -  disabled  managed: no (dev/unmanaged)
  path      D:\...\plugins\devplug
  source    -
  sha256    -
  signature none (not recorded)

  # 登録表にはあるが plugins.toml にエントリがない（Settings の「移除」後など）
  plugin    linecount 0.1.0  unregistered  managed
  path      D:\...\plugins\wasm\linecount
  source    ...
  sha256    ...
  signature ...
  ```

  `signature` 行の表記は記録値に応じて `trusted "<signer>" (<先頭16 hex>)` / `untrusted (<先頭16 hex>)` / `checksums-only (publisher not verified)` / `unsigned (no checksums)`。`previous` 行はロールバック地点があるときだけ出ます。`enabled`/`disabled` は `plugins.toml` の `[[wasm]] enabled`、`path` はそのエントリのパスです（`unregistered` は記録された `install_dir`、無ければ `<install root>/<id>`）。
- **空・終了コード**: どちらにもエントリが無ければ `count     0` と `plugins   (none)` を出して終了コード 0。登録表が壊れている場合や `plugins.toml` が読めない/壊れている場合は `refused …` で終了コード 1。
- **注意**: `list` が表示する `signature` は**記録時点**の信頼状態です。その後 `noh plugin trust` / `untrust` で信頼ストアを変えても既存レコードは書き換わりません（再検証は `noh plugin verify` 等で行う）。また CLI は起動中の LumaFiles を検知しません（反映には再起動または Settings 保存が必要）。

### 8.13 `noh plugin uninstall` / `update` / `rollback` — 管理対象プラグインの削除・更新・確認・巻き戻し（P5-a-1 / P5-a-2）

```sh
noh plugin uninstall <ID> [--purge] [--config-dir DIR] [--install-dir DIR] [--plugins-file FILE]
noh plugin update [<ID>] [--from FILE_OR_URL] [--check] [--require-signature] [--trusted-key PUBLIC_KEY]... [--config-dir DIR] [--install-dir DIR] [--plugins-file FILE]
noh plugin rollback <ID> [--config-dir DIR] [--install-dir DIR] [--plugins-file FILE]
```

3 コマンドとも、操作対象は `<install root>/installed.toml` に記録された**管理対象（managed）**プラグインだけです（`update --check` は ID を省略すると全管理対象を確認します）。dev ビルドや手動登録のエントリ、未記録の id は拒否され、ファイルは変更されません。共通の `--install-dir` / `--plugins-file` / `--config-dir` の意味は §8.12 と同じです。登録表が壊れている場合は 3 コマンドとも変更前に `refused …` exit 1。管理対象ディレクトリ `<install root>/<id>`・バックアップ `<install root>/<id>.prev`・`--purge` 対象の `data/<id>`/`cache/<id>` は、実際のディレクトリがインストールルート内に収まっているか（symlink/junction で外へ解決されないか）を検査し、少しでも外れる場合は拒否します。`[[wasm]]` エントリが同じ id で別パスを指している場合も拒否します（`--plugins-file` で対応するファイルを指定）。

#### `noh plugin uninstall <ID> [--purge]`

- `<install root>/<id>` とロールバックバックアップ `<install root>/<id>.prev` をインストールルート内の隠し退避名へ移動してから、`plugins.toml` からその id の `[[wasm]]` エントリだけを削除して保存し、登録表から id を削除して保存します。`plugins.toml` や登録表の書き込みに失敗した場合はディレクトリを元に戻し（`plugins.toml` も復旧）、プラグインはインストールされたままにします。成功後に退避したディレクトリを削除します。
- 既定ではプラグインのデータとキャッシュを**残します**: `<install root>/data/<id>`（host KV を含む）と `<install root>/cache/<id>`。出力は `kept data …` / `kept cache …`。`--purge` を付けると両方を再帰的に削除し `purged data …` / `purged cache …`（存在しなければ `(not present)`）を出します。
- 出力（成功時）:

  ```text
  removed   D:\...\plugins\wasm\linecount (linecount 0.1.0)
  removed   D:\...\plugins\wasm\linecount.prev (rollback backup)   # バックアップがあった場合
  unregistered linecount from D:\...\plugins.toml
  kept data D:\...\plugins\wasm\data\linecount                    # --purge なら purged data ...
  kept cache D:\...\plugins\wasm\cache\linecount                  # --purge なら purged cache ...
  note      restart LumaFiles or save the Settings page so it drops the cached plugin root/host for linecount
  ```

  既にインストール先ディレクトリが無い場合は `removed   <dir> (already absent)`、`plugins.toml` にエントリが無い場合は `unregistered <id> (no entry in <plugins.toml>)`。Settings の「移除」後など `unregistered managed` の状態でもそのまま削除できます。
- 終了コード: 成功 0。管理対象でない・不正な id・パス検査失敗・書き込み失敗は `refused   …` で 1（変更なし）。登録・削除は成功したが退避ディレクトリや `data`/`cache` の削除に失敗した場合は `warning   could not delete/purge …; remove it by hand` を出して 1（手動掃除が必要）。
- 完了後は LumaFiles を再起動するか Settings を保存して、キャッシュされたプラグインルート/ホストを解放させます（CLI は起動中のアプリを検知できません）。

#### `noh plugin update [<ID>] [--from FILE_OR_URL] [--require-signature] [--trusted-key PUBLIC_KEY]...`

- 更新パッケージ（P5-a-2）: `--from` があればその**ローカル `.lfp` または `https://` URL**、無ければ登録表の `source`（`settings:` 接頭辞は剥がす）を使います。記録 `source` が `://` を含む場合は HTTPS URL として毎回ダウンロード、それ以外はローカルパス（存在しなければ `refused` exit 1）。`http://`・`ftp://`・`file://` など非 HTTPS の URL は curl を実行する前に `refused   only https:// URLs are supported for remote downloads` で exit 1。HTTPS の検証・システム `curl`・上限（128 MiB / 120 秒）・一時ディレクトリ削除は §8.8 と同じで、ダウンロード成功時は検証前に `download  <url> (N bytes)` を出し、`package` 行も URL を表示します。ローカル `--from` はダウンロードしません。`--from <https URL>` で更新成功すると新しい `source` はその URL、`--from <ローカル>` なら絶対パスになり、`previous.source` には置き換えた版の旧 `source` が残ります（登録 URL は要求した URL で、リダイレクト先ではない）。`--check` を付けた場合は下の「`update --check`」を参照（インストールも書き込みもしません）。
- 検証: `install` と同じく完全性（checksum）・署名・信頼ストア（`<config>/trusted-keys.toml`）を検証します。`--require-signature` は信頼済み有効署名を要求し、`--trusted-key <PUBLIC_KEY>` は今回だけの一時信頼（ストアには書かない、複数指定可）。検証ログとして `package` / `plugin <id> <version> (api …; kinds: …)` / `checksums …` / `signature …` と、未署名・未信頼時の warning を出します（`verify` と同表記）。ダウンロード失敗・curl 不在・空ファイル・上限超過も `refused` exit 1 で、現在の版・登録表・バックアップは変わりません。
- バージョン: パッケージ id が `<ID>` と一致し、バージョンが**ドット区切りの純数字**で現在より**厳密に新しい**こと（例: `0.2.0 > 0.1.0`、`1.0` と `1.0.0` は等しい）。等しい場合は `up to date <id> <version> (nothing changed)` を出して**終了コード 0**（何も変更しない）。より古い・プレリリース等の非数値バージョン・別 id・改ざん・`--require-signature` 不合格は `refused` exit 1 で、現在の版・登録表・既存バックアップは一切変わりません。
- 手順: 新パッケージを検証してインストールルート内の隠し staging ディレクトリへ展開 → 既存 `<id>` を `<id>.prev` に、staging を `<id>` に交換 → 登録表に新メタデータと `previous`（置き換えた版の version/sha256/source/署名情報、`backup_dir = "<id>.prev"`）を保存 → 古いバックアップを削除。**古いバックアップは置き換えられ、回転地点は常に直近の 1 つだけ**です。`plugins.toml` は書き換えません（`[[wasm]]` があれば従来どおり管理ディレクトリを指している必要があります）。展開・交換・保存のどこで失敗してもディレクトリ/バックアップを元に戻し、現在の版を維持します。
- 出力（成功時）:

  ```text
  package   D:\packages\linecount-0.2.0.lfp
  plugin    linecount 0.2.0 (api 0.2; kinds: content)
  checksums 1 files ok (META-INF/checksums.sha256)
  signature none (checksums only: publisher not verified)
  warning   the package is not signed; checksums only detect corruption, the publisher cannot be verified
  updated   linecount 0.1.0 -> 0.2.0
  backup    D:\...\plugins\wasm\linecount.prev (rollback with `noh plugin rollback linecount`)
  note      content columns and F3 viewers pick up the updated plugin on next use; WASM fs roots (and an already-open settings page) need a settings save or app restart
  ```

  終了コード 0（成功 / `up to date`）。検証・バージョン・登録表・書き込みの失敗は 1。更新後は content 列/F3 は次回使用で新しいコンポーネントを拾いますが、WASM fs ルートと開いている Settings は設定保存または再起動が必要です。リモート候補の場合は `package` の前に `download  <url> (N bytes)` が入り、`package` 行は URL になります（例: `download  https://example.invalid/releases/linecount-0.2.0.lfp (12345 bytes)`、`package   https://example.invalid/releases/linecount-0.2.0.lfp`）。等しいバージョンでもダウンロードと検証は行われ、そのうえで `up to date … (nothing changed)` になります。

##### `noh plugin update --check` — 更新可否だけを確認する（P5-a-2）

```sh
noh plugin update [<ID>] --check [--from FILE_OR_URL] [--require-signature] [--trusted-key PUBLIC_KEY]... [--config-dir DIR] [--install-dir DIR] [--plugins-file FILE]
```

- **対象**: `<ID>` を指定すればその管理対象 1 件、省略すれば登録表の全管理対象。`--from` はローカル `.lfp` または `https://` URL で、指定時は記録 `source` の代わりにその候補と比較します。**`--from` と `--check` を併用するときは `<ID>` が必須**（無ければ ``refused   `--check --from <FILE_OR_URL>` needs a plugin id: …``）。未知の id は `refused` exit 1。登録表が壊れている場合も `refused` exit 1。
- **検証と比較**: 候補を `update` と同じ手順で解決し、checksums・署名・信頼（`--require-signature`、一時 `--trusted-key`）を検証します。候補の id が対象プラグインと一致しなければ失敗。非 HTTPS の `--from` URL や記録元ファイル不在も、そのプラグインの `cannot check: <理由>` 行になります（exit 1）。バージョンはドット区切り純数字で比較し、**現在より新しければ update available、等しいか古ければ up to date**（ダウングレード候補は up to date として扱い、更新も提案しません）。候補の検証失敗（改ざん・署名不足・ダウンロード失敗・壊れたバージョン等）はそのプラグインの失敗として理由を表示します。`--check` は**バージョンだけを報告**し、署名状態やダウンロード行（`download`/`package`/`signature`）は表示しません。リポジトリ索引の `sha256` は比較に使いません（記録 `source` のパッケージまたは `--from` を直接検証）。
- **出力行**:
  - `check     <id> <installed> -> <available>  update available`
  - `check     <id> <installed>  up to date`
  - `check     <id> <installed>  cannot check: <reason>`（例: `checksum mismatch for component.wasm`、`download failed for <url>: curl exited with status 22: …`、`the publisher key … is not trusted (--require-signature)`、記録元ファイル不在）
  - 末尾に `checked   <N> managed plugin(s): <U> update available(s), <X> up to date, <Y> failed`（1 のときは `1 managed plugin` / `1 update available`、0 や 2 以上は複数形）。空の登録表では `check     (no managed plugins)` に続けて `checked   0 managed plugins: 0 updates available, 0 up to date, 0 failed`。
- **終了コード**: **選択した全プラグインを確認できたなら 0**（更新が見つかっても 0）。1 件でも `cannot check` があれば 1。未知 id・`--from` と id なし・壊れた登録表/信頼ストアは `refused` exit 1。`--check` は設定ディレクトリ・インストール先・登録表・`plugins.toml` を一切書き換えず、HTTPS 候補は一時ディレクトリへ落として確認後に削除します（設定ディレクトリが無い場合は作られません）。`--plugins-file` は `update` と引数を揃えるために受け付けますが読みません。
- 出力例:

  ```text
  check     linecount 0.2.0  up to date
  check     hexdump 0.1.0  up to date
  checked   2 managed plugins: 0 updates available, 2 up to date, 0 failed
  ```

#### `noh plugin rollback <ID>`

- `<ID>` が管理対象で、登録表に `previous` があり、`<install root>/<id>.prev` が存在する実ディレクトリで、その中の `plugin.toml` が記録された previous の id/version と一致し、`dist/<id>.wasm` を持っていることが条件です。どれか欠ける・不一致（バックアップが別物/壊れている）・現在の版が無い/ディレクトリでない・書き込み失敗は `refused` exit 1 で、現在の版とバックアップは変更しません。`previous` が無い（未更新、または既にロールバック済み）場合は `… has no previous version to roll back to`。
- 現在の `<id>` を隠し名へ移し、`<id>.prev` を `<id>` に戻し、登録表を previous の version/sha256/source と署名情報へ戻して `previous` を消去します（`installed_at` は現在時刻に更新）。previous に署名情報が無い手書きレコードは `checksums-only` として復元し、**trusted には昇格させません**。登録表の保存に失敗したら両方のディレクトリを元へ戻します。成功後に置き換え前の新しい版ディレクトリを削除します。
- 出力（成功時）:

  ```text
  rolled back linecount 0.2.0 -> 0.1.0
  signature trusted "BoBO" (0123456789abcdef)
  backup    none (rolled-back version removed; use `noh plugin update linecount --from <FILE>` to roll forward)
  note      content columns and F3 viewers pick up the restored plugin on next use; WASM fs roots (and an already-open settings page) need a settings save or app restart
  ```

- 終了コード: 成功 0、拒否 1。**ロールバックは一方通行**で、バックアップは消費されます（もう一度 rollback しても `previous` が無いので拒否）。元の新しい版へ戻す（前へ進める）には、その版の `.lfp` を `noh plugin update <ID> --from <FILE>` で再適用します。新しい版ディレクトリの削除に失敗した場合は `warning   could not delete the rolled-back-from install at …` を出して終了コード 1（手動削除が必要）。

#### 共通の制限（P5-a-1 / P5-a-2）

- **HTTPS ダウンロード（P5-a-2）**: システムの `curl` が必要です（見つからなければ `refused … cannot start curl …; install curl or pass a local .lfp file`）。テスト/特殊環境では `NOHRS_CURL` で別プログラムを指定できます。TLS 証明書検証・CA・リダイレクトは curl に委譲し、`--proto =https`/`--proto-redir =https` で HTTPS のみ、`--tlsv1.2` 以上、`--max-time`（既定 120 秒）・`--max-filesize`（既定 128 MiB）は固定（CLI で変更不可）。プロキシ・認証・カスタム CA・リトライ・帯域制御の設定はありません。記録される `source` は要求した URL で、最終リダイレクト先ではありません。
- **リポジトリ（P5-a-2）**: 索引はキャッシュせず、`search`/`repo refresh`/`install --repo` のたびに再取得します。索引は署名・認証されておらず、`sha256` は整合性確認のみ（パッケージ自身の checksums/署名検証は別途実施）。GitHub release/リポジトリ探索、`user/repo`・git clone・zip 展開、semver 範囲/プレリリース解釈、ダウングレード、複数リポジトリの自動フォールバックはありません（`install --repo` は明示した 1 リポジトリのみ）。`repo add` は HTTPS 索引を取得せず URL 検証だけ行います（`repo refresh` で確認）。
- **`update --check`（P5-a-2）**: 手動実行のみで、バックグラウンドの自動更新チェック/通知はありません。バージョンのみを報告し、署名状態やダウンロード行は表示しません。索引の `sha256` は使いません。候補のダウンロード/検証は行いますが、インストール・登録表・設定は変更しません。
- **Settings UI / release**: Settings 側にリポジトリ管理・`update --check`・更新/ロールバック/アンインストールの UI はなく、これらは CLI のみです。今回の P5-a-2 は CLI と `nohrs-plugin-package` のみの変更で、**release は未再ビルド**（実アプリは P4.5-d/P5-a-1 時の pid 25412・sha256 `2cc69453efd9…` のまま）。
- 更新時に権限の差分を比較して再同意を求める仕組みはありません（manifest は新パッケージのものをそのまま使用）。ロールバック地点は 1 つだけで、多段ロールバックや roll-forward 専用コマンドはありません。
- `list` の信任表示は記録時点のスナップショットです。`uninstall`/`update`/`rollback` は起動中の LumaFiles を検知できないため、反映には再起動または Settings 保存が必要です。
- Settings の `.lfp` インストールは `install_managed_package` で登録表を先に検証し、ディレクトリ展開と登録表保存の後に `plugins.toml` を保存します（その保存が失敗した場合は `unregistered managed` が残り、CLI `uninstall` で掃除できます）。CLI `install` で登録表の保存に失敗した場合は `refused` exit 1 となり、ディレクトリ/`[[wasm]]` が既に更新されている可能性があるため、表示に従って再試行または手動確認してください。
- 実装とテストの全体は [wasm-plugins.md](./wasm-plugins.md) §2.5–§2.6/§10.2–§10.3 を参照。回帰は `cargo test -p nohrs-cli --test plugin_dist`（14 件）と `--test plugin_remote`（14 件）、`nohrs-plugin-package` 49 件 + 1 ignored + 11 integration、`settings::plugins` 16 件で確認しています。

### 8.14 `noh plugin repo add/list/remove/refresh` と `noh plugin search` — リポジトリ索引と検索（P5-a-2）

```sh
noh plugin repo add <NAME> <SOURCE> [--config-dir DIR]
noh plugin repo list [--config-dir DIR]
noh plugin repo remove <NAME> [--config-dir DIR]
noh plugin repo refresh [NAME] [--config-dir DIR]
noh plugin search [QUERY] [--repo NAME] [--config-dir DIR]
```

サーバープロトコルや中央レジストリは使わず、**`index.toml` 1 枚**（ローカルファイルまたは `https://` URL）をリポジトリとして登録し、`install --repo` と `search` で参照します。索引はキャッシュせず、`repo refresh` / `search` / `install --repo` のたびに読み込み（HTTPS は一時ファイルへダウンロードし、終了時に削除）ます。索引仕様・パッケージの URL 解決・インストール時の検証は [設計 §10 P5-a-2](./LumaPlugin-设计与边界约定.md) も参照。

#### リポジトリ一覧 `repositories.toml`

- 場所: `<config>/plugins/repositories.toml`（`--config-dir DIR` で切替）。存在しなければ空。書式は `version` なしの TOML:
  ```toml
  [[repo]]
  name = "local"
  source = 'D:\plugins\repo\index.toml'      # 絶対パス、または https:// URL
  ```
- `name`: 1〜32 文字の ASCII `[A-Za-z0-9_-]`、先頭は英数字、**大文字小文字を区別**、重複不可。
- `source`: `https://` URL またはローカルの `index.toml` 絶対パス。`repo add` ではローカルディレクトリも受け付け、`<ディレクトリ>/index.toml` に正規化します（ローカルファイルは存在する必要あり）。HTTPS URL は URL 検証のみで保存され、**`repo add` は取得しません**。`http://`/`ftp://`/`file://` は拒否。相対パスは拒否。
- ファイルが存在して壊れている（TOML 不正・未知キー・不正な名前/ソース・重複名）場合は **fail closed** で、`repo add/list/remove/refresh`・`search`・`install --repo` が `refused` exit 1。書き込みは一時ファイル + rename の原子的更新。
- `repo add` は既存の同名リポジトリを置き換えず拒否します（``refused   repository "local" is already configured (…); remove it first with `noh plugin repo remove local` ``）。消してから再追加すれば別ソースに変更できます。

#### 索引 `index.toml`（v1）

```toml
version = 1                          # 省略可（既定 1）。対応は 1 のみ

[[plugin]]
id = "linecount"                     # [a-z0-9_]{1,32}、索引内で一意
name = "Line Count"                  # 任意。検索表示用（空/省略時は id）
version = "0.2.0"                    # 必須。空でなく前後に空白なし（semver 解釈はしない）
description = "Counts lines of text files"  # 任意
sha256 = "<64 lowercase hex>"        # 任意。.lfp ファイルの SHA-256（整合性確認のみ）
url = "packages/linecount-0.2.0.lfp" # 必須。相対パスまたは絶対 https:// URL
```

- 未知フィールドは拒否（`deny_unknown_fields`）。`id` 不正、`version` 空/前後空白、`sha256` が 64 桁小文字 hex でない、`url` 空/前後空白、重複 id は索引エラー（`repository index <source> is malformed/invalid: …`）。`version` は文字列で、`name` が空白のみなら id を表示します。
- **`url` の解決**:
  - `https://…` の絶対 URL はそのまま使用（HTTP/その他 scheme は拒否）。
  - 相対パスは、ローカル索引なら**索引ファイルのディレクトリ**、HTTPS 索引なら**索引 URL のディレクトリ**を基準に解決。相対パスに scheme、先頭 `/`、`.`/`..` セグメント、空セグメント、`?query`/`#fragment`、`//`（プロトコル相対）は不可。HTTPS 索引ではバックスラッシュも不可、ローカル索引では絶対パス/ドライブ指定も不可。
- 索引は**署名も認証もされません**。`sha256` はダウンロードした `.lfp` が索引の記載と一致するかだけを見る整合性チェックで、索引の信頼性を保証しません。`install --repo` は索引 `sha256`（あれば）を確認した後、パッケージ自身の `META-INF/checksums.sha256` と Ed25519 署名/信頼ストアを通常どおり検証します。`sha256` が無い索引は warning を出して通常検証へ進みます。`sha256` 不一致は verify/unpack 前に拒否します。

#### `noh plugin repo add <NAME> <SOURCE>` / `list` / `remove <NAME>` / `refresh [NAME]`

- `repo add`: 成功で `added     repository <name> -> <source>` と `file      <repositories.toml>`。ローカルディレクトリ指定は `<dir>/index.toml` として保存。不正な名前・重複・非 HTTPS URL・存在しないローカルソース・空ソースは `refused` exit 1（ファイル変更なし・curl 実行なし）。
- `repo list`: `file      <repositories.toml>`、`count     <N>`、各 `repo      <name>  <source>`（追加順）。空なら `repos     (none)`。一覧ファイルが無くても作成せず exit 0。
- `repo remove <NAME>`: 成功で `removed   repository <name> (<source>)` と `file …`。未登録名は `refused   repository "<name>" is not configured (known: …)` で exit 1。
- `repo refresh [NAME]`: 指定した 1 つ（省略時は全設定済み）の索引を取得・解析し、全エントリの `url` が解決可能かも検証します（インストール・キャッシュ・一覧の書き換えはしません）。成功は `repo      <name>  <N> entry|entries  <source>`、失敗は `error     repo <name>: <reason>`。全件成功なら exit 0、1 件でも失敗すれば exit 1（成功した他の行は表示）。未設定で名前省略なら `repos     (none)` で exit 0、未知の名前は `refused` exit 1。HTTPS 索引は 1 回ダウンロードして一時ファイルを削除します。
- 出力例:
  ```text
  > noh plugin repo refresh local --config-dir D:\tmp\config
  repo      local  2 entries  D:\tmp\repo\index.toml
  > noh plugin repo refresh nope --config-dir D:\tmp\config
  refused   repository "nope" is not configured (known: local)
  ```

#### `noh plugin search [QUERY] [--repo NAME]`

- 設定済み全リポジトリ（`--repo NAME` で 1 つに限定）の索引を毎回新規に読み込み、エントリを表示します。`--repo` の未知の名前は `refused` exit 1、リポジトリ未設定も ``refused   no repositories are configured; add one with `noh plugin repo add <NAME> <SOURCE>` `` で exit 1。
- `QUERY` は空白区切りの語に分割し、**すべての語**が `id`・`name`・`description` を連結した文字列に**大文字小文字を区別せず**部分一致すること（語が空なら全件）。`version` や `url` は検索対象ではありません。
- 読み込めたリポジトリごとに `repo      <name>  <source>` を出し、マッチしたエントリを
  `plugin    <id> <version>  <表示名>  <description>  (repo <name>)`
  の形で出力します（`description` が空ならその部分は省略。同じ id が複数リポジトリにあれば両方出ます）。
- 索引の読み込みに失敗したリポジトリは `error     repo <name>: <source を含む理由>` を出してスキップし、他のリポジトリの結果は表示します。
- 終了コード: 選択したリポジトリのうち **1 つ以上読み込めたら 0**（その他のリポジトリが失敗していても、マッチ 0 件でも 0）。1 つも読み込めなければ 1。マッチ 0 件（1 つ以上読み込めた場合）は `plugins   (no matches)` を表示。設定ファイル・索引・インストール先は書き換えず、一時ダウンロードも残しません。
- 出力例:
  ```text
  > noh plugin search hex bytes --config-dir D:\tmp\config
  repo      local  D:\tmp\repo\index.toml
  plugin    hexdump 0.1.0  Hex Dump  Shows bytes as hex  (repo local)
  > noh plugin search no-such-plugin --config-dir D:\tmp\config
  repo      local  D:\tmp\repo\index.toml
  plugins   (no matches)
  ```
- 制限: 索引のキャッシュ・署名/信頼・ページング・並べ替え・インストール済み表示はありません。検索はテキスト一致のみで、バージョン範囲・権限・対応 OS 等での絞り込みはありません。リポジトリは `repositories.toml` に列挙されたものだけが対象で、GitHub 等の自動探索は行いません。

---

## 9. 実装メモ

### 9.1 ゴミ箱台帳 (`nohrs-store` の `trash` テーブル)

「戻す」ためには**どこから消したか**が要りますが、その情報の出どころは OS によって違います。

| | 元パスの記録 | `noh restore` の実装 |
|---|---|---|
| **Linux** | OS が `.trashinfo` に保存 | `trash::os_limited` に委譲 |
| **Windows** | OS が `$I` ファイルに保存 | 同上 |
| **macOS** | Finder の非公開 `.DS_Store` のみ | **nohrs 自身の台帳**を使う |

macOS では `trash` クレートの `os_limited` モジュールがそもそもコンパイルされず、さらに macOS 実装は
`trashItemAtURL_resultingItemURL_error(&url, None)` と呼んでいてゴミ箱内の移動先を捨てています。
そこで nohrs は、**OS のゴミ箱はそのまま使いつつ**、自前の台帳を横に置きます。実体は
`nohrs-store` のメタデータ DB (`$XDG_DATA_HOME/nohrs/db.sqlite`) の `trash` テーブルで、
`nohrs_store::TrashLedger` trait 越しに読み書きします ([`persistence.md`](./persistence.md) §2)。
捨てたもの自体は Finder のゴミ箱に普通に入るので、ユーザーの慣れた復元経路を壊しません。

台帳には移動先ではなく**元のパス・ファイル名・サイズ・mtime・削除時刻**を記録し、
ゴミ箱内の実体は**復元時に**それらで突き合わせます。ゴミ箱が名前を変えて受け入れた場合
(`notes.txt` → `notes 2.txt`) も候補に含めますが、認めるのは**ゴミ箱自身が衝突回避に使う形**
だけです。すなわち拡張子が同じで、ステムが「元のステム + 半角スペース + 次のどちらか」に
なっているものに限ります。

- **連番** — 2 以上の 10 進数字、ゼロ埋めなし (`notes 2.txt`, `notes 10.txt`)。
  ゴミ箱は 2 つ目の到着を `2` と数え、桁を揃えないので、`notes 1.txt` や
  `notes 02.txt` はユーザーが付けた名前です
- **時刻** — `H.MM.SS AM` / `PM`、時は 1〜12、分秒は 2 桁で 60 未満
  (`notes 10.30.15 AM.txt`)。`notes 99.99.99 AM.txt` は形が似ているだけの別物です

単なる前方一致にすると `notes-backup.txt` のような**別のファイル**まで候補に入り、
サイズが同じでゴミ箱に入った時刻が近ければ、それを `notes.txt` として復元 (あるいは
`trash purge` で完全削除) しかねません。スペースまでで止めても `notes backup.txt` が
残るので、接尾辞の形まで見ます。移動はサイズと mtime を保存するので、
名前の条件と合わせればこれで候補を十分に絞れます。

候補が複数残ったときに勝つのは、**名前が一番それらしいもの**ではなく
**その行が書かれた時刻に最も近くゴミ箱へ入ったもの**です (移動は ctime を更新するので、
それが「いつ来たか」の代わりになります)。ゴミ箱は最初に来たものに元の名前を残して後から来たものを
改名するため、名前の一致を優先すると、名前・サイズ・mtime が同一な 2 つのコピーで
**新しい行に古いファイルを割り当ててしまう** — つまり中身を取り違えて復元します。
ctime を持たないプラットフォームでは全候補が同距離になり、従来どおり名前で決まります。

台帳は `fs::ops::trash_path` が書くため、**GUI から捨てたものも `noh restore` で戻せます**
(逆も同じ)。台帳への書き込みに失敗しても削除自体は失敗扱いにせず、`tracing` に警告を出します
(すでに移動は済んでいるため)。

**台帳を書くのは、それを読む側がいるプラットフォームだけ**です。Linux / Windows では OS の索引が
同じ情報を持っていて `OsStore` がそちらから復元するので、読み手のいない二重記録が
際限なく伸びるのを避けています。そちらでは `db.sqlite` を開くことすらしません
(`nohrs_cli::ledger::open_if_needed`)。

行の順序も台帳の仕事です。削除時刻は `trashed_at` (ナノ秒) に持ちますが、同一時刻の
タイブレークは行 id (単調増加) が行うため、`noh restore` の「直近の 1 件」は常に確定します。

### 9.2 プラットフォームによる差

- **一覧の範囲**: Linux / Windows では OS のゴミ箱索引を読むので、**他のアプリが捨てたものも**
  一覧に出ます。macOS では nohrs が捨てたものだけです。
- **同一秒内の順序**: 台帳は行 id を持つので、macOS では同じ瞬間に捨てた複数のアイテムでも
  「直近の 1 件」が確定します。Linux / Windows の削除時刻は OS 側が秒精度でしか持たないため、
  同じ秒に複数捨てた直後の `noh restore` (引数なし) はそのうちの 1 件になります。
  複数消したときは `--all` かパス指定を使ってください。
- **外部ボリューム**: macOS で外部ボリュームから捨てたものは
  `/Volumes/<name>/.Trashes/<uid>` に入るため、まだ追跡していません。
- ゴミ箱から (Finder などで) 消えたアイテムの台帳行は、`noh trash list` が見つけられなかった時点で
  破棄されます。復元も完全削除もできない行を永遠に残さないためです。

### 9.3 テスト

- 破壊的操作は `Store` / `Backend` trait 越しに行います。ヘッドレス CI にはデスクトップのゴミ箱が
  無く実際の `trash::delete` を呼べないため、テストは記録用のフェイク実装や、
  一時ディレクトリを指した `LedgerStore` で検証します。
- `LedgerStore` はゴミ箱ディレクトリと台帳の両方を注入できるので、macOS が実際に通る経路
  (in-memory の `SqliteStore` + 一時ゴミ箱ディレクトリ) を全プラットフォームの CI でテストできます。
- プロセス配線 (実 stdio のロック、実ゴミ箱のオープン、環境変数の読み取り) は
  `nohrs-cli/src/main.rs` に集約し、ライブラリ側は解析とエンジンだけにしてあります。
