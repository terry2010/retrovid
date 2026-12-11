# RetroVid — 3DS / PSP / PS Vita 向け動画変換ツール

[English](README.md) · [简体中文](README.zh-CN.md) · **日本語**

RetroVid は、普通の動画をワンクリックで **Nintendo 3DS**（3D サイドバイサイド動画を含む）、**PSP**、**PS Vita** で再生できる形式に変換するデスクトップ向け動画変換ツールです。ffmpeg を内蔵しているため、追加のインストールは不要です。macOS、Windows、Linux に対応し、Rust と egui GUI フレームワークで開発されています。

![RetroVid メインウィンドウ（日本語）](.github/screenshots/main-ja.png)

## 特徴

- **3DS 3D 動画**：SBS / オーバーアンダー / アナグリフ / 半幅 など 12 種類の 3D ソースを自動認識 → topos 3DS 動画プレーヤー向けの 800×240 SBS MKV
- **PSP / PS Vita**：480×272 MP4（AVC baseline）、960×544 MKV（High profile）
- **字幕焼き付け**：外部/内蔵字幕（GBK/BIG5/UTF-8 自動変換）、SBS ソースでは両眼字幕+3D 深度オフセット対応
- **音声トラック選択**：マルチ音声ソースから任意のトラックを選択
- **テスト変換ウィンドウ**：音声付きで元映像と出力をプレビュー、任意区間を 3s/5s/10s/30s テスト変換、サンプルクリップ保存
- **バッチキュー**：ドラッグ&ドロップ、順次変換、`.part` 未完成ファイル保護、失敗時自動クリーンアップ
- **ffmpeg 同梱**：インストール不要ですぐ使える
- **三カ国語 UI**：English / 中文 / 日本語、システム言語を自動検出

## ダウンロード

[Releases](../../releases) ページ：macOS（.dmg）、Windows（.zip）、Linux（tar.gz）。

macOS 版は ad-hoc 署名です——初回起動時は右クリック → 開く をご利用ください。

## ビルド

```bash
cargo build --release
# ffmpeg/ffprobe の静的ビルドを bin/ に置くと自動的にバンドルされます
./target/release/retrovid
```

## テスト

```bash
cargo test                    # ユニットテスト
cargo test --test e2e         # 全自動 e2e（合成ソース→実変換→ピクセル/パラメータ検証）
cargo llvm-cov                # カバレッジ（ゲート ≥90%）
```

## よくある質問

### RetroVid とは何ですか？

RetroVid は、動画ファイルを Nintendo 3DS、PSP、PS Vita 向けに変換する無料のソース公開型デスクトップアプリです。3DS 3D 出力、字幕焼き付け、音声トラック選択、バッチ変換に対応しています。

### どのデバイスと形式に対応していますか？

- **Nintendo 3DS**：3D 動画を 800×240 のサイドバイサイド（SBS）MKV に変換（topos プレーヤー向け）
- **PSP / PS Vita**：480×272 MP4（AVC baseline）および 960×544 MKV（High profile）

### ffmpeg のインストールは必要ですか？

不要です。リリース版には静的ビルドの ffmpeg が含まれています。ソースからビルドする場合のみ、静的ビルドの ffmpeg/ffprobe を `bin/` に置く必要があります。

### 3DS 向けに 3D 動画を変換できますか？

できます。サイドバイサイド、オーバーアンダー、アナグリフ、半幅などのレイアウトを含む 12 種類の 3D ソースを検出し、800×240 SBS MKV を出力します。

### 字幕を動画に焼き付けられますか？

できます。外部字幕と内蔵字幕のどちらも出力動画に焼き付けられます。GBK、BIG5、UTF-8 の字幕は自動的に変換されます。

### 対応しているOSは？

macOS（.dmg）、Windows（.zip）、Linux（tar.gz）です。ビルド済みパッケージは [Releases](../../releases) ページにあります。

### RetroVid は無料ですか？

非商用利用は無料で、ライセンスは Business Source License 1.1 です。商用の競合製品としての利用は禁止されています。各リリースは公開から 4 年後に自動的に Apache-2.0 へ移行します。詳細は [LICENSE](LICENSE) をご覧ください。

## ライセンス

**Business Source License 1.1** —— ソース公開、非商用利用は自由、商用競合は禁止。
各リリースは公開から **4 年**後に自動的に **Apache-2.0**（真のオープンソース）へ移行します。詳細は [LICENSE](LICENSE)。

同梱の FFmpeg は GPL ライセンスの独立プログラム（mere aggregation）です。そのソースとライセンス情報は [NOTICE](NOTICE) をご覧ください。
