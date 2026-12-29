# 彗星星軌

把縮時照片做成星星拖著尾巴的影片（Windows）。只使用實際拍到的像素，不補幀、不生成內容，也不會改動原照片。

## 功能

- 彗星尾巴：長度、亮度可調，也可以一直累積成星軌
- 自動分開天空與地景，可用筆刷修改
- 去除飛機和衛星，保留流星
- 開頭單純縮時；結尾收回成星點，或累積成完整星軌
- 天空去閃
- 自動分辨不同場景，可排隊一次輸出
- 16:9、直式 9:16、原始比例，最高 4K
- 讀過的資料夾會記住，下次直接開啟

支援 JPG、TIFF、PNG 連號照片。

## 執行

需要 Python 3.12 和 [ffmpeg](https://ffmpeg.org/download.html)。`ffmpeg.exe` 放進 `原始碼` 資料夾，或加入 PATH。

```powershell
python -m venv .venv
.venv\Scripts\pip install -r requirements.txt
.venv\Scripts\python 原始碼\app.py
```

## 打包成 exe

```powershell
cd 原始碼
..\.venv\Scripts\pyinstaller --noconfirm --onefile --windowed --name 彗星星軌 --icon icon.ico --exclude-module tkinter --exclude-module PySide6.QtNetwork --exclude-module PySide6.QtQml --exclude-module PySide6.QtQuick app.py
```

完成後在 `原始碼\dist`，把 `ffmpeg.exe` 放在 exe 旁邊即可使用。

## 程式結構

| 檔案 | 內容 |
|---|---|
| `app.py` | 介面 |
| `engine.py` | 讀照片、尾巴計算、影片輸出 |
| `skymask.py` | 分離天空與地景 |
| `movers.py` | 找出飛機和衛星 |
| `cache.py` | 預覽快取 |

## 已知限制

- 極暗、又剛好壓在飛機線上的流星，可能會被切到一部分
- 橫跨連續兩張照片的流星，可能被當成飛機
