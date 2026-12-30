# 編譯與開發

介面用 egui，運算全部自己寫，不需要 Python、Qt 或 OpenCV。

## 編譯

```powershell
cd rust
$env:CARGO_TARGET_DIR = "C:\comet-build"
cargo build --release
```

需要 Rust（gnu 工具鏈）和 MinGW-w64。輸出位置要用純英文路徑：MinGW 的連結器不認得中文。產生的 `comet-star.exe` 就是主程式，改名成 `彗星星軌.exe`，旁邊放 `ffmpeg.exe` 即可使用。需要支援 AVX2 的處理器（約 2013 年以後）。

## 命令列

另外有不開視窗的 `comet.exe`：`comet 工作.json`，欄位見 `src/main.rs` 的 `Job` 和 `src/comet.rs` 的 `Params`。例如：

```json
{"folder": "D:/照片", "find_planes": true, "params": {"start": 0, "end": 120, "clean": true},
 "video": "D:/輸出.mp4", "size": 3840, "fps": "29.97", "codec": "libx264", "crf": 16, "ffmpeg": "D:/ffmpeg.exe"}
```

存照片用 `stills`（單張）或 `stack`（整段疊到這一張上），`"full": true` 是原照片的解析度，結果存成 `dump` 資料夾裡的 .npy。

## 模組

| 檔案 | 內容 |
|---|---|
| `jpeg.rs` | JPEG 解碼、編碼，和 libjpeg 的整數運算相同 |
| `img.rs` | 縮放、濾波、形態學、連通區域、距離轉換、傅立葉 |
| `photo.rs` | 照片清單、Lanczos 縮放（AVX2）、構圖 |
| `seq.rs`、`sky.rs`、`movers.rs` | 場景與位移、天空範圍、飛機 |
| `comet.rs`、`video.rs` | 尾巴、去閃、結尾、輸出 |
| `pool.rs` | 重複使用大塊記憶體 |
| `preview.rs` | 1920 px 預覽與播放 |
| `cache.rs`、`store.rs` | 照片快取、設定檔 |
| `gui/`、`app.rs` | 介面 |

## 測試

- `cargo run --release --example uitest -- a 工作資料夾 照片資料夾`：用模擬的滑鼠和鍵盤操作整個介面（`b` 是多場景的資料夾）
- `examples/check.rs`、`load.rs`、`bench.rs`：核對中間結果、量速度用

早期的 Python 版在 Git 歷史裡（`afd59f9`），畫面和這一版逐項比對過，99.9% 以上的數值相同。
