# RetroVid

[English](README.md) · [简体中文](README.zh-CN.md) · **日本語**

レトロ携帯ゲーム機向け動画変換ツール——普通の動画をワンクリックで **3DS / PSP / PS Vita** 再生可能な形式に変換します。

![RetroVid メインウィンドウ（日本語）](.github/screenshots/main-ja.png)

## 特徴

- **3DS 3D 動画**：SBS / オーバーアンダー / アナグリフ / 半幅 など 12 種類の 3D ソースを自動認識 → topos 対応の 800×240 SBS MKV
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

## ライセンス

**Business Source License 1.1** —— ソース公開、非商用利用は自由、商用競合は禁止。
各リリースは公開から **4 年**後に自動的に **Apache-2.0**（真のオープンソース）へ移行します。詳細は [LICENSE](LICENSE)。

同梱の FFmpeg は GPL ライセンスの独立プログラム（mere aggregation）です。そのソースとライセンス情報は [NOTICE](NOTICE) をご覧ください。
