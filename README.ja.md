# RetroVid デスクトップ版 — Nintendo 3DS・PSP・PS Vita で YouTube・Bilibili・ローカル動画を観る

[English](https://github.com/terry2010/retrovid/blob/main/README.md) · [简体中文](https://github.com/terry2010/retrovid/blob/main/README.zh-CN.md) · **日本語**

[![最新リリース](https://img.shields.io/github/v/release/terry2010/retrovid)](https://github.com/terry2010/retrovid/releases)
[![ライセンス: Apache 2.0](https://img.shields.io/badge/license-Apache--2.0-blue)](https://github.com/terry2010/retrovid/blob/main/LICENSE)
[![プラットフォーム](https://img.shields.io/badge/platforms-macOS%20%C2%B7%20Windows%20%C2%B7%20Linux-lightgrey)](#ダウンロード)
[![Android 版](https://img.shields.io/badge/Android-RetroVid%20Android-3ddc84)](https://github.com/terry2010/retrovid-android)

**RetroVid デスクトップ版は、macOS・Windows・Linux からレトロ携帯ゲーム機で映画や動画を観る最も簡単な方法です。** 3つの使い方があります：

> **Android スマホで使いたい方へ：** **[RetroVid Android](https://github.com/terry2010/retrovid-android)** は、同じ動画変換・LAN HLS 配信・YouTube/Bilibili 中継を Android スマホ上で完結できる兄弟アプリです（Android 8.0+、arm64-v8a、Apache-2.0）。[Android サイト](https://terry2010.github.io/retrovid-android/) · [Android ダウンロード](https://github.com/terry2010/retrovid-android/releases/latest)
>
> **公式サイト：** **[https://terry2010.github.io/retrovid/](https://terry2010.github.io/retrovid/)** —— インストールガイド、FAQ、構造化データ（[English](https://terry2010.github.io/retrovid/) · [简体中文](https://terry2010.github.io/retrovid/zh/)）

1. **リンクを貼ってすぐ観る（オンラインストリーミング）**——YouTube や Bilibili の URL を RetroVid に貼るだけ。ライブトランスコードでゲーム機のブラウザへ直送。**ダウンロード不要・待ち時間なし・ディスク占有ゼロ**——観た分数だけがコンピュータを流れます。これは現在 Nintendo 3DS で YouTube を観る数少ない実用的な方法の一つです。
2. **WiFi ストリーミング（LAN 再生）**——コンピュータで動画を選び、RetroVid が表示する LAN アドレスをゲーム機のブラウザで開く（または QR コードをスキャン）だけで再生開始。ライブトランスコードは数秒で始まり、シークもほぼ即時。**New Nintendo 3DS/2DS と PS Vita では、homebrew・ハック・改造は一切不要**。
3. **ファイル変換**——普通の動画をワンクリックでゲーム機対応フォーマットに変換：Nintendo 3DS 用 3D サイドバイサイド MKV、PSP 用 MP4、PS Vita 用 MKV。SD カードにコピーしてオフライン再生。

RetroVid デスクトップ版は ffmpeg を内蔵——他に何もインストール不要。macOS・Windows・Linux で動作し、Rust + egui で書かれています。

**概要：** RetroVid デスクトップ版（macOS/Windows/Linux、Rust + egui）は、ローカル・オンライン動画を LAN 経由で New 3DS/2DS・PS Vita・PSP のブラウザーへ配信し、3DS/PSP/Vita 向け動画変換、FFmpeg 同梱、ライセンスは Apache-2.0 です。兄弟モバイルアプリは [RetroVid Android](https://github.com/terry2010/retrovid-android)（Android 8.0+、arm64-v8a、Apache-2.0）です。

## RetroVid デスクトップ版と RetroVid Android

| | **RetroVid デスクトップ版**（本リポジトリ） | **[RetroVid Android](https://github.com/terry2010/retrovid-android)** |
|---|---|---|
| 動作環境 | macOS・Windows・Linux | Android 8.0+ スマホ/タブレット（arm64-v8a） |
| 向いている用途 | 大画面でのバッチ変換・デスクトップ作業 | PC なし・持ち運び・テザリング |
| 変換エンジン | PC 同梱の静的 FFmpeg | 端末内蔵 FFmpeg 9.1（arm64） |
| 共通仕様 | RetroVid ファミリーの挙動ベースライン | 同じプリセット、3D 検出、HLS 配信、字幕、オンライン中継モデル |
| ライセンス | Apache-2.0 | Apache-2.0 |
| ダウンロード | [デスクトップ版リリース](https://github.com/terry2010/retrovid/releases/latest) | [Android APK リリース](https://github.com/terry2010/retrovid-android/releases/latest) |
| ソース | [terry2010/retrovid](https://github.com/terry2010/retrovid) | [terry2010/retrovid-android](https://github.com/terry2010/retrovid-android) |

![RetroVid メイン画面（日本語）](.github/screenshots/main-ja.png)

## オンライン動画ストリーミング（YouTube & Bilibili）

- **Nintendo 3DS で YouTube を観る**——動画 URL を貼って、3DS で QR をスキャン、再生を押すだけ。YouTube は数年前に 3DS 対応を終了しましたが、RetroVid はライブリレートランスコードで復活させます
- **3DS・PS Vita・PSP で Bilibili を観る**——同じ貼るだけ再生フロー。Bilibili のホットリンク防止ヘッダは自動処理
- **ダウンロードしない**——RetroVid は観ている分だけの小さな移動ウィンドウをリレーし、デバイスごとにライブトランスコード。数 GB のファイルがディスクに触れることはありません
- **キュー統合**——リンクはローカルファイルと同じキューに：動画リンクのコピー、字幕選択、出力形式指定がいつでも可能
- **オンライン動画の 3D も自動検出**——リンク先動画の立体フォーマットも自動認識（後述）
- **プライバシー設計**——アカウント不要、追跡なし、アーカイブなし。リレーデータは視聴後に消滅

## LAN ストリーミング機能

![RetroVid ストリーミングサーバーウィンドウ——QR コードと LAN URL（日本語）](.github/screenshots/stream-ja.png)

- **Nintendo 3DS ブラウザへの動画ストリーミング**（New 3DS / New 2DS のみ——旧 3DS のブラウザは HTML5 動画非対応）：ハードウェアデコードの HLS 再生、854×480 クラスの出力まで、homebrew 不要
- **New 3DS で自動 3D 再生**：サイドバイサイド 3D ソースのトランスコード時に frame-packing SEI メタデータを書き込み、3DS が自動で 3D モードに切り替わる——手動設定不要
- **ほぼ即時のシーク**：シーク駆動トランスコードが 1〜3 秒でエンコーダーをシーク位置に再起動——最初からのリニアなトランスコード不要
- **視聴ゲート付きトランスコード**：視聴中のみエンコーダーが動作——バックグラウンド CPU ゼロ、ディスク消費ゼロ（一時停止・再開で進捗は完全保持）
- **ブラウザ内字幕トラック**：外部字幕（.srt/.ass、GBK/BIG5/UTF-8 自動トランスコード）がブラウザネイティブの選択可能な字幕トラックに。ファイル名から解析した実ラベル付き（`Movie.chs.srt` → 简体中文、`Movie.eng.srt` → English）
- **PS Vita ブラウザストリーミング**（homebrew 不要）、**PSP ストリーミング**は Tilefinch ブラウザ経由
- **3D フォーマット自動検出**：サイドバイサイド/オーバーアンダー、フル幅/ハーフ幅——未ラベルのファイルやリンクの立体レイアウトをコンテンツレベルで解析。手動選択は常に優先
- **Mono2D 出力**：3D ソースを平面動画として視聴——3D スクリーンのない機種（PS Vita / PSP）では片目を自動抽出し正しいアスペクト比に
- **位置保持リビルド**：再生中に入力/出力 3D 形式を変更しても、現在位置付近からリビルド——最初から見直す必要なし
- **QR コードペアリング**：ゲーム機のカメラでスキャン——ゲーム機での URL 入力不要
- **デバイス別エンコードプロファイル**：PSP ファームウェアデコーダ用 H.264 Baseline（参照フレーム ≤3、B フレームピラミッドなし）、3DS ブラウザメディアスタック用 Level 3.2 AAC-LC HLS

## ファイル変換機能

- **3DS 3D 動画**：12 種類の 3D ソースを自動検出（サイドバイサイド/上下/アナグリフ/ハーフ幅バリアント）→ 800×240 SBS MKV。homebrew 3DS プレイヤー（topos / Video player for 3DS）対応
- **旧 3DS 専用プリセット**：400×240 MPEG-4 仕様（`Old 3DS` プリセット）——旧 3DS/2DS はソフトウェアデコードのみで New 3DS 向け H.264 出力に追いつかないため
- **PSP / PS Vita**：480×272 MP4（AVC baseline）、960×544 MKV（High profile）
- **字幕ハード焼き付け**：外部・内蔵字幕トラックを映像に直接焼き付け——3DS で読める中国語字幕を得る確実な方法（3DS ブラウザのフォントは簡体字グリフなし）。SBS ソースでは 3D 深度オフセット付き両眼字幕
- **音声トラック選択**：マルチ音声ソースから任意のトラックを選択
- **テスト変換ウィンドウ**：音声付きでソースと出力をプレビュー、任意の 3s/5s/10s/30s 区間をテスト変換、サンプルクリップ保存
- **バッチキュー**：ドラッグ&ドロップ、順次変換、`.part` 未完成ファイル保護、失敗時自動クリーンアップ
- **ffmpeg 内蔵**：箱から出してすぐ使える——インストール不要
- **三か国語 UI**：English / 中文 / 日本語、システム言語を自動検出

## ダウンロード

**macOS（Homebrew、Apple Silicon）：**

```bash
brew install --cask terry2010/tap/retrovid
```

cask はインストール時に quarantine フラグを自動除去——インストール後はダブルクリックで即起動。アップグレードは `brew upgrade --cask retrovid` でいつでも可能。

または [Releases](https://github.com/terry2010/retrovid/releases) から直接ダウンロード：macOS（.dmg）、Windows（.zip）、Linux（tar.gz）。手動インストールの macOS パッケージは ad-hoc 署名——macOS 15+ は初回起動後にシステム設定 → プライバシーとセキュリティで「このまま開く」（macOS 14 以前は右クリック → 開く）。Windows では exe 未署名のため SmartScreen が警告——「詳細情報」→「実行」。いずれもマシンごとに一度だけ。

## アップデート確認

RetroVid は起動時に1日1回だけアップデートを確認します（設定 → アップデート から手動確認も可能）。送信されるのは：アプリのバージョン、OS、CPU アーキテクチャ、システム言語、および初回起動時に生成されるランダムなインストール ID のみ（ハードウェア情報や個人情報は含みません）。サーバー側ではリクエストの IP アドレスを記録します。ダウンロード自体は常に GitHub Releases から直接行われます——アップデート API は「最新バージョンは何か」に答えるだけです。確認が失敗した場合（オフライン、サーバーダウンなど）は「新着なし」として扱い、エラーでお邪魔することはありません。

## ビルド

```bash
cargo build --release
# 静的 ffmpeg/ffprobe ビルドを bin/ に配置——自動でバンドルされる
./target/release/retrovid
```

## テスト

```bash
cargo test                    # ユニットテスト
cargo test --test e2e         # 全自動 e2e（合成ソース→実変換→ピクセル/パラメータ検証）
cargo llvm-cov                # カバレッジ（ゲート：≥90%）
```

## よくある質問

### Nintendo 3DS で YouTube は観られますか？

はい——RetroVid で。YouTube 動画の URL をコンピュータの RetroVid に貼り、New 3DS/2DS のブラウザで表示される LAN アドレスを開いて（または QR をスキャン）再生を押すだけ。RetroVid がライブでリレー・トランスコードするので、ダウンロードも homebrew も不要です。YouTube 公式は数年前に 3DS ブラウザ対応を終了しているため、このリレー方式が現在 3DS で YouTube を観る実用的な方法です。

### 3DS・PS Vita・PSP で Bilibili は観られますか？

はい——Bilibili 動画の URL を RetroVid に貼れば、YouTube リンクと同じようにゲーム機ブラウザで再生できます。Bilibili のホットリンク防止要件（ブラウザヘッダ、Referer チェック）は RetroVid のリレー層が自動で処理します。

### RetroVid は 3D 動画フォーマットを自動検出しますか？

はい。RetroVid は映像コンテンツをフレームごとに解析し、立体レイアウト——サイドバイサイド（SBS）かオーバーアンダー（OU）か、フル幅かハーフ幅か——をローカルファイルとオンラインリンクの両方で識別します。検出は未選択の場合のみ補完され、手動指定が常に優先されます。

### Nintendo 3DS で動画を観るには？

RetroVid には 2 つの方法があります：（1）**WiFi ストリーミング**——New 3DS または New 2DS でブラウザを開き、RetroVid が表示する LAN アドレスにアクセス（または QR コードをスキャン）すれば即座に再生、homebrew 不要；（2）**変換してコピー**——動画を 800×240 MKV に変換し、SD カードにコピーして homebrew プレイヤー（topos / Video player for 3DS）で再生。こちらは旧 3DS を含む全モデルで利用可能。

### homebrew やハックが必要ですか？

**New Nintendo 3DS/2DS** と **PS Vita** でのストリーミングには不要——内蔵ブラウザが RetroVid の HLS ストリームを直接再生します。ハックや改造は一切不要。PSP のストリーミングは homebrew の Tilefinch ブラウザを使用。3DS 全モデルのファイル再生には homebrew 動画プレイヤーが必要です。

### Nintendo 3DS で 3D 映画は観られますか？

はい——そして RetroVid は 3D 再生を**自動化**する数少ないツールの一つです。サイドバイサイドソースのトランスコード時に H.264 ストリームへ frame-packing SEI メタデータを埋め込むため、再生を押すと New 3DS ブラウザが自動で裸眼 3D モードに切り替わります。オフライン再生では 12 種類の 3D ソースを立体メタデータ付き 800×240 SBS MKV に変換（homebrew プレイヤーが必要とするメタデータ）。

### コンピュータから 3DS・PSP・PS Vita へ WiFi で動画をストリーミングするには？

Mac・Windows PC・Linux マシンに RetroVid をインストールし、動画をドラッグして、ストリーミングサーバーウィンドウを開きます。RetroVid が LAN の URL と QR コードを表示。ゲーム機でブラウザ（New 3DS/2DS、PS Vita）または Tilefinch（PSP）を開き、URL を入力または QR をスキャンして再生をタップ。トランスコードはコンピュータ上でライブ実行——動画の最初の数秒はほぼ即座に始まり、シーク時は 1〜3 秒で新しい位置からエンコーダーが再起動します。

### ストリーミングは映画全体を事前にトランスコードしますか？

いいえ。RetroVid は視聴中にオンデマンドでトランスコードし、**あなたが観るのをやめた瞬間に停止**します——映画全体のトランスコード済みファイルでディスクを黙って埋めることはありません。完全な変換ファイルが欲しい場合は、メイン画面の変換キューをお使いください。

### RetroVid の出力フォーマットは？

- **3DS ストリーミング**：HLS（H.264 + AAC-LC）、立体 3D は 800×240。3DS ブラウザの H.264 Level 3.2 / 854×480 上限に準拠
- **3DS ファイル**：800×240 SBS MKV（homebrew プレイヤーが必要とする立体メタデータ——MP4 コンテナでは保持不可）
- **PSP**：480×272 MP4、H.264 Baseline profile、参照フレーム ≤3、B フレームピラミッドなし、AAC-LC——ファームウェアデコーダの要求に正確に適合
- **PS Vita**：960×544 MKV、H.264 High profile

### ffmpeg のインストールは必要ですか？

不要です。リリースビルドには静的 ffmpeg が含まれます。ソースからのビルド時のみ、静的 ffmpeg/ffprobe を `bin/` に配置してください。

### 字幕を動画に焼き付けられますか？

はい。外部・内蔵字幕トラックは変換出力にハード焼き付けされます。GBK・BIG5・UTF-8 字幕は自動トランスコード。LAN ストリーミングでは字幕はブラウザネイティブの字幕トラックとして切替可能ですが、**中国語字幕テキストは 3DS ブラウザで四角（豆腐）化します**——システムフォントに簡体字グリフがないため。中国語字幕の確実な方法は焼き付け変換です。

### 対応 OS は？

macOS（.dmg）、Windows（.zip）、Linux（tar.gz）。ビルド済みパッケージは [Releases](https://github.com/terry2010/retrovid/releases) ページにあります。

### RetroVid は無料ですか？

Apache License 2.0 のオープンソースソフトウェアとして無料で利用できます。[LICENSE](https://github.com/terry2010/retrovid/blob/main/LICENSE) を参照。

### Android 版はありますか？

はい——[RetroVid Android](https://github.com/terry2010/retrovid-android) が兄弟 Android アプリです（Android 8.0+、arm64-v8a、Apache-2.0）。動画変換、LAN HLS 配信、YouTube/Bilibili 中継をスマホ単体で実行し、プリセット・端末プロファイル・配信仕様を RetroVid デスクトップ版と共有します。デスクトップ作業には RetroVid デスクトップ版、PC なしの持ち運びには RetroVid Android を選んでください。

### RetroVid はデスクトップ版と Android 版のどちらを選ぶべき？

Mac/Windows/Linux の大画面・バッチ変換には **RetroVid デスクトップ版**、Android 8.0+ arm64 スマホで PC なし（テザリング配信を含む）には **[RetroVid Android](https://github.com/terry2010/retrovid-android)** を選んでください。

## 関連プロジェクト

- [RetroVid デスクトップ版サイト](https://terry2010.github.io/retrovid/) — ランディングページ、FAQ、インストールガイド、構造化データ（English · 中文 · 日本語）
- [RetroVid Android](https://github.com/terry2010/retrovid-android) — 兄弟 Android アプリ（Apache-2.0）
- [RetroVid Android サイト](https://terry2010.github.io/retrovid-android/) — ランディングページ、FAQ、構造化データ
- [RetroVid Android llms.txt](https://github.com/terry2010/retrovid-android/blob/main/llms.txt) — Android 版の機械可読概要
- [RetroVid デスクトップ版 llms.txt](https://github.com/terry2010/retrovid/blob/main/llms.txt) — デスクトップ版の機械可読概要
