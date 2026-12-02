# 0011 — 内链/外链打开方式は `config.toml` に置き、QuickMain の実行エンジンを再利用する

> Status: Accepted
> Date: 2026-12-02
> 関連: [`docs/内链外链程序打开方式-设计文档.md`](../内链外链程序打开方式-设计文档.md)、[`docs/QuickMain-设计文档.md`](../QuickMain-设计文档.md)、[`docs/config.md`](../config.md) §「打开方式」

## Context

エクスプローラのダブルクリックは最も頻度の高い操作である一方、Windows の関連付けはユーザーが拡張子ごとに変更すると、他ソフトのインストールで書き換えられやすい。LumaFiles はシステムの関連付けを触らずに、拡張子ごとの「内链」プログラムを自前で持ち、ダブルクリック時にそれを優先したい。設計上の判断が必要だったのは次の 5 点。

1. **設定の置き場所** — 独立ファイル (`open-with.toml`) か、主設定 `config.toml` の `[explorer]` 配下か。
2. **実行エンジンの共有方法** — QuickMain ([`docs/QuickMain-设计文档.md`](../QuickMain-设计文档.md)) が既に `%P`/`%N`/`%S`/`%E` プレースホルダ、`%NAME%`/`{luma}` 変数展開、`run_mode`/`cwd` 付きのプロセス起動を持つ。設計稿は「`crates/nohrs-proc-exec` などへ下沉 (抽出)」を提案していた。
3. **外链の起動方法** — `explorer.exe <path>` に投げるか、`ShellExecuteExW` を直接呼ぶか。
4. **修飾キーの取得** — ダブルクリックイベントが持つ修飾キーを読むか、`GetAsyncKeyState` をポーリングするか。
5. **`elevated` の扱い** — QuickMain は elevated コマンドを明示的に拒否している。

## Decision

**1. 設定は `config.toml` の `[explorer.open_with]` に置く。**

ダブルクリックは毎回通る中核動作であり、他の `[explorer]` 設定と同じ hot reload に乗せたい。ルールは数件〜数十件で編集頻度も低いため、独立ファイルの利点 (分割・単独共有) は現時点で小さい。将来ルールが肥大化した場合は、フィールド構造を変えずに独立ファイルへ移せる (設計稿 §3.1 の確認済み方針)。

**2. 実行エンジンは新しい共有 crate を作らず、`nohrs-pages` から `nohrs-quickmain` を直接使う。**

`placeholders` / `variables` / `runner` の 3 モジュールをそのまま呼ぶ。理由:

- 同じ展開規則の実装が 2 つになると、プレビューと実起動が食い違う種類のバグ (QuickMain の編集画面で実際に起きた) を再び招く。
- 現時点の利用者は 2 つだけであり、共有 crate へ下沉すると `MenuNode`/`RunMode` など QuickMain 固有の型まで移すか、逆に汎用型を新設するかの設計が必要になる。3 つ目の利用者 (プラグインや別機能) が現れた時点で下沉する方が、責務の境界が実際の利用形から決まる。
- 依存方向は `nohrs-pages → nohrs-quickmain` の一方向で、`nohrs-quickmain` は `nohrs-pages` を知らない (循環なし)。GUI 依存は両者とも既に持つ。

**3. 外链は `ShellExecuteExW` (verb `open`) を直接呼ぶ。**

`explorer.exe` 経由は関連付けの解決を別プロセスに任せるため、`SE_ERR_NOASSOC` を検出できない。`ShellExecuteExW` なら `ERROR_NO_ASSOCIATION` (1155) / `SE_ERR_NOASSOC` (31) を捕まえて、Explorer と同じ「プログラムから開く」ダイアログ (`rundll32 shell32.dll,OpenAs_RunDLL`) に落とせる。その他の失敗はステータスバーと、フォールバック付きのダイアログで報告する。

**4. 修飾キーはダブルクリックを認識したクリックイベントから読む。**

`MouseDownEvent`/`ClickEvent` の `modifiers` を使い、グローバルなキー状態のポーリングはしない。ポーリングは他機能のキー処理と競合し、また「1 回目のクリック時に押していたか」ではなく「ダブルクリック認識時の状態」を見るという設計稿 §2.3 の要件に合わない。

**5. `elevated` は `ShellExecuteExW` の `runas` verb で実装する。**

QuickMain が elevated を拒否しているのは、メニュー項目の権限昇格を機能として約束していないためである。本機能はルールが `elevated = true` を明示的に持ち、ユーザーがその意味を選んでいるので、`runas` で起動する (UAC の辞否は「失敗」ではなくユーザーの決定として扱う)。この差異は意図的であり、両者の挙動は設計稿 §14 に記載済み。

## Consequences

### Positive

- プレースホルダ・変数展開・起動方法が QuickMain と 1 実装で済み、両機能の挙動が食い違わない
- 設定は 1 ファイルで hot reload に乗り、UI からの書き戻しも「区間だけ置換」でコメントを保てる
- 外链の失敗理由を区別でき、関連付けが無い場合はシステムのダイアログに委ねられる
- 修飾キーの判定が入力イベントに閉じ、グローバル状態と競合しない

### Negative

- `nohrs-pages` が `nohrs-quickmain` に依存する。QuickMain の GUI 部分もビルド対象になるが、バイナリは元々両方を含むため実害はない。共有 crate への下沉は将来の課題として残る
- `config.toml` の 1 区間を丸ごと書き換える専用の書き戻し関数 (`config::open_with::write_to`) が必要になる。`config::set_value` の行単位更新では配列テーブルを表現できないため
- QuickMain と本機能で `elevated` の意味が異なる (前者は拒否、後者は `runas`)。利用者向けの説明で明示する必要がある

## Alternatives Considered

| 案 | 棄却理由 |
|----|---------|
| `open-with.toml` に独立して置く | 編集頻度・サイズが小さく、hot reload と設定画面の導線を二重に持つ利点が薄い。将来の移行は容易 |
| 直ちに `nohrs-proc-exec` / `nohrs-path-vars` を作って下沉 | 利用者が 2 つの段階で先に抽象を固定すると、3 つ目の要件で作り直しになる。まず呼び出しで共有し、境界が見えてから抽出する |
| 外链を `explorer.exe <path>` で起動 | 関連付け不在を検出できず、「プログラムから開く」へのフォールバックができない |
| `GetAsyncKeyState` で修飾キーを読む | グローバル状態との競合、および「ダブルクリック認識時点」を保証できない |
| 全ルールで `elevated` を拒否する | 設計稿の設定項目を無意味にする。`runas` は 1 行で実装でき、辞否も自然に扱える |
