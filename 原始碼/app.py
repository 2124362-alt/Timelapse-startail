"""彗星星軌：把縮時照片做成星星拖著尾巴的影片。"""
import copy, ctypes, hashlib, json, os, sys, tempfile, threading, time, traceback
from dataclasses import replace

import cv2
import numpy as np
from PySide6.QtCore import QPointF, QRectF, Qt, QThread, QTimer, Signal
from PySide6.QtGui import (QColor, QFont, QIcon, QImage, QKeySequence, QLinearGradient, QPainter, QPainterPath, QPen,
                           QPixmap, QShortcut)
from PySide6.QtWidgets import (QApplication, QButtonGroup, QCheckBox, QComboBox, QDialog, QFileDialog, QFrame, QGridLayout,
                               QHBoxLayout, QLabel, QMainWindow, QMessageBox, QProgressBar, QPushButton, QScrollArea, QSizePolicy,
                               QSlider, QSpinBox, QVBoxLayout, QWidget)

import cache
import engine as eng
import skymask
from engine import Cancelled, Params
from skymask import SkyMask

NAME = "彗星星軌"
ACCENT = "#E9B95C"
EMPTY = "把縮時照片的資料夾拖進來，或按右上角「選擇資料夾」"
QSS = """
* { font-family: "Microsoft JhengHei UI"; font-size: 10pt; color: #E4E2DC; }
QMainWindow, QScrollArea, #panel { background: #1C1D20; border: none; }
QDialog { background: #25272B; }
#stage, #bar { background: #131416; }
#section { background: #25272B; border-radius: 8px; }
#title { font-size: 11pt; font-weight: 600; }
#hint { color: #A3A19B; font-size: 9pt; }
#value { color: #E9B95C; }
#notice { background: #3A3221; border-radius: 6px; padding: 8px; color: #F0D9A8; font-size: 9pt; }
QPushButton { background: #35383E; border: 1px solid #474B52; border-radius: 6px; padding: 6px 12px; }
QPushButton:hover { background: #40444B; }
QPushButton:focus, QComboBox:focus, QSpinBox:focus { border-color: #E9B95C; }
QPushButton:checked { background: #5A4A26; border-color: #E9B95C; }
QPushButton:disabled { color: #74736F; background: #2A2C30; border-color: #35383E; }
#primary { background: #E9B95C; border-color: #E9B95C; color: #1C1D20; font-weight: 600; padding: 9px 12px; }
#primary:hover { background: #F2C876; }
#primary:disabled { background: #4A4335; border-color: #4A4335; color: #8C8574; }
QComboBox, QSpinBox { background: #1C1D20; border: 1px solid #474B52; border-radius: 6px; padding: 5px 8px; }
QComboBox::drop-down { border: none; width: 26px; }
QComboBox::down-arrow { image: url(ARROW); width: 12px; height: 12px; }
QComboBox QAbstractItemView { background: #25272B; selection-background-color: #5A4A26; border: 1px solid #474B52; }
QSlider::groove:horizontal { height: 4px; background: #474B52; border-radius: 2px; }
QSlider::sub-page:horizontal { background: #E9B95C; border-radius: 2px; }
QSlider::sub-page:horizontal:disabled { background: #5C5647; }
QSlider::handle:horizontal { width: 16px; height: 16px; margin: -6px 0; border-radius: 8px; background: #F4F1EA; }
QSlider::handle:horizontal:disabled { background: #74736F; }
QProgressBar { background: #35383E; border: none; border-radius: 3px; height: 6px; }
QProgressBar::chunk { background: #E9B95C; border-radius: 3px; }
QCheckBox::indicator { width: 16px; height: 16px; border: 1px solid #6A6E76; border-radius: 4px; background: #1C1D20; }
QCheckBox::indicator:checked { background: #E9B95C; border-color: #E9B95C; }
QScrollBar:vertical { background: #1C1D20; width: 10px; }
QScrollBar::handle:vertical { background: #474B52; border-radius: 5px; min-height: 30px; }
QScrollBar::add-line, QScrollBar::sub-line { height: 0; }
QToolTip { background: #25272B; border: 1px solid #474B52; padding: 4px; }
"""


DERIVED = ("sky", "planes", "start", "end", "intro", "outro_len", "hold")     # 由場景或秒數換算，不直接存


def timed(p, rate, intro, outro, hold):
    """開頭、結尾、定格的秒數換算成張數。"""
    p = replace(p, intro=min(round(intro * rate), p.end - p.start))
    on = p.outro != "none"
    return replace(p, outro_len=min(round(outro * rate), p.end - p.begin) if on else 0, hold=round(hold * rate) if on else 0)


def rate_of(fps):
    a, _, b = eng.FPS[fps].partition("/")
    return int(a) / int(b or 1)


# ---------------------------------------------------------------- 設定檔（每個照片資料夾各記一份）
class Store:
    def __init__(self):
        self.path = os.path.join(eng.app_dir(), "設定.json")
        self.data = {}
        for p in (self.path, self._fallback()):
            try:
                with open(p, encoding="utf-8") as f:
                    self.data = json.load(f)
                break
            except (OSError, ValueError):
                pass

    @staticmethod
    def _fallback():
        return os.path.join(os.environ.get("APPDATA", os.path.expanduser("~")), NAME, "設定.json")

    def save(self):
        for p in (self.path, self._fallback()):
            try:
                os.makedirs(os.path.dirname(p), exist_ok=True)
                with open(p + ".tmp", "w", encoding="utf-8") as f:
                    json.dump(self.data, f, ensure_ascii=False, indent=1)
                os.replace(p + ".tmp", p)
                return
            except OSError:
                continue

    def mask_path(self, folder, key):
        tag = hashlib.md5((os.path.normcase(os.path.abspath(folder)) + "|" + key).encode()).hexdigest()[:12]
        return os.path.join(os.path.dirname(self.path), "天空範圍", tag + ".png")

    def save_mask(self, path, sky):
        try:
            os.makedirs(os.path.dirname(path), exist_ok=True)
            cv2.imencode(".png", np.uint8(sky) * 255)[1].tofile(path)
            return True
        except OSError:
            return False

    @staticmethod
    def load_mask(path, shape):
        try:
            a = cv2.imdecode(np.fromfile(path, np.uint8), cv2.IMREAD_GRAYSCALE)
        except (OSError, cv2.error):
            return None
        return a > 127 if a is not None and a.shape == shape else None

    def folder(self, path):
        return self.data.setdefault("folders", {}).setdefault(os.path.normcase(os.path.abspath(path)), {})


# ---------------------------------------------------------------- 背景工作
def to_qimage(a):
    a = np.ascontiguousarray(a)
    h, w = a.shape[:2]
    return QImage(a.data, w, h, 3 * w, QImage.Format_RGB888).copy()


class Task(QThread):
    """跑一次的長工作：分析、輸出。"""
    progress = Signal(int, int, float, str)
    done = Signal(object)
    failed = Signal(str)
    cancelled = Signal()

    def __init__(self, fn, parent=None):
        super().__init__(parent)
        self.fn, self.cancel = fn, threading.Event()

    def run(self):
        ctypes.windll.kernel32.SetThreadExecutionState(0x80000001)       # 工作期間不讓電腦睡眠
        try:
            r = self.fn(lambda k, n, eta=-1.0, text="": self.progress.emit(k, n, eta, text), self.cancel)
        except Cancelled:
            self.cancelled.emit()
        except MemoryError:
            self.failed.emit("記憶體不足。請關掉其他程式後再試一次。")
        except Exception as e:
            traceback.print_exc()
            self.failed.emit(str(e) or type(e).__name__)
        else:
            self.done.emit(r)
        finally:
            ctypes.windll.kernel32.SetThreadExecutionState(0x80000000)


class PreviewThread(QThread):
    """永遠只處理最新的一個請求；新的請求會中斷舊的。"""
    image = Signal(QImage, int, bool)          # 畫面, 第幾張, 是否為播放中
    busy = Signal(str, int, int)
    idle = Signal()
    ended = Signal()
    failed = Signal(str)

    def __init__(self, parent=None):
        super().__init__(parent)
        self.cv, self.job, self.cancel, self.quit_ = threading.Condition(), None, threading.Event(), False
        self.comet, self.key, self.seq, self.last = None, None, None, None

    def request(self, *job):
        with self.cv:
            self.job = job
            self.cancel.set()
            self.cv.notify()

    def shutdown(self):
        with self.cv:
            self.quit_ = True
            self.cancel.set()
            self.cv.notify()
        self.wait(5000)

    def run(self):
        while True:
            with self.cv:
                while self.job is None and not self.quit_:
                    self.cv.wait()
                if self.quit_:
                    return
                job, self.job = self.job, None
                self.cancel = threading.Event()
            try:
                getattr(self, "do_" + job[0])(*job[1:])
                if self.job is None:
                    self.idle.emit()
            except Cancelled:
                pass
            except Exception as e:
                traceback.print_exc()
                self.failed.emit(str(e) or type(e).__name__)

    def do_stop(self):
        pass

    def do_release(self):
        self.comet = self.key = None

    def do_source(self, seq, p, i):
        self.image.emit(to_qimage(seq.preview(i, seq.geometry(p))), i, False)
        self.last = None

    def _comet(self, seq, p):
        k = (id(seq), eng.PreviewComet.key(p))
        if k != self.key:
            self.comet = None
            if p.deflicker != "off":
                self.busy.emit("計算天空去閃", 0, 0)
            self.comet = eng.PreviewComet(seq, p, self.cancel)
            self.key = k
        self.comet.p = p
        return self.comet

    def do_still(self, seq, p, i, deep=False):
        if not p.start <= i <= p.end:
            return self.do_source(seq, p, i)
        if self.last != i:                     # 換張時先給原圖，尾巴算好再換上
            self.do_source(seq, p, i)
        c, t0 = self._comet(seq, p), time.time()

        def prog(k, n):
            if time.time() - t0 > .4:
                self.busy.emit("計算彗星尾巴", k, n)

        self.image.emit(to_qimage(c.frame(i, self.cancel, prog, deep)), i, False)
        self.last = i

    def do_play(self, seq, p, i, fps):
        if not p.start <= i < p.end:
            i = p.start
        self.do_still(seq, p, i, True)
        self.idle.emit()
        self.last = None
        due = time.perf_counter()
        for j, a in self.comet.play(i + 1, p.end, self.cancel):
            self.image.emit(to_qimage(a), j, True)
            due = max(due + 1 / fps, time.perf_counter() - .1)
            if self.cancel.wait(max(0, due - time.perf_counter())):
                raise Cancelled
        if self.cancel.wait(p.hold / fps):     # 最後定格
            raise Cancelled
        self.ended.emit()


# ---------------------------------------------------------------- 預覽畫面與天空範圍筆刷
class Canvas(QWidget):
    painted = Signal()                         # 塗完一筆
    folder_dropped = Signal(str)
    GROUND = 0x6E6E1C12                        # 地景的紅色半透明（預乘 ARGB）

    def __init__(self):
        super().__init__(objectName="stage")
        self.setAttribute(Qt.WA_StyledBackground)
        self.setSizePolicy(QSizePolicy.Expanding, QSizePolicy.Expanding)
        self.setMinimumSize(480, 300)
        self.setMouseTracking(True)
        self.setAcceptDrops(True)
        self.empty = EMPTY
        self.img, self.geo = None, None
        self.zoom, self.cx, self.cy = 1.0, .5, .5
        self.mask, self.painter, self.over, self.over_img = None, None, None, None
        self.editing, self.add, self.brush, self.snap = False, True, 40, True
        self.undo_stack, self.stroke, self.pan, self.mouse = [], None, None, None

    # ---- 座標
    def rect_(self):
        w, h = (self.img.width(), self.img.height()) if self.img else (16, 9)
        k = min(self.width() / w, self.height() / h) * self.zoom
        W, H = w * k, h * k
        x = (self.width() - W) / 2 if W <= self.width() else min(0, max(self.width() - W, self.width() / 2 - self.cx * W))
        y = (self.height() - H) / 2 if H <= self.height() else min(0, max(self.height() - H, self.height() / 2 - self.cy * H))
        return QRectF(x, y, W, H)

    def to_mask(self, pos):
        r, g = self.rect_(), self.geo
        return (pos.x() - r.x()) / r.width() * g.cw + g.cx, (pos.y() - r.y()) / r.height() * g.ch + g.cy

    # ---- 遮罩
    def set_mask(self, sky):
        self.mask = sky.copy()
        self.rebuild()

    def rebuild(self):
        if self.mask is None or self.geo is None:
            return
        w, h = self.geo.cw, self.geo.ch
        self.over = np.zeros((h, w), np.uint32)
        self.over_img = QImage(self.over.data, w, h, 4 * w, QImage.Format_ARGB32_Premultiplied)
        self.paint_over(0, 0, *self.mask.shape[::-1])

    def paint_over(self, x0, y0, x1, y1):
        g, (h, w), (H, W) = self.geo, self.over.shape, self.mask.shape
        a, b = max(y0 - g.cy, 0), min(y1 - g.cy, h, H - g.cy)
        c, d = max(x0 - g.cx, 0), min(x1 - g.cx, w, W - g.cx)
        if a < b and c < d:
            self.over[a:b, c:d] = np.where(self.mask[a + g.cy:b + g.cy, c + g.cx:d + g.cx], 0, self.GROUND)

    def dab(self, pos):
        x, y = self.to_mask(pos)
        px, py = self.stroke["at"] or (x, y)
        n = max(1, int(np.hypot(x - px, y - py) / max(self.brush / 3, 1)))
        for k in range(1, n + 1):
            box = self.painter.dab(self.mask, px + (x - px) * k / n, py + (y - py) * k / n, self.brush,
                                   self.stroke["value"], self.snap)
            if box:
                self.paint_over(*box)
        self.stroke["at"] = (x, y)
        self.update()

    def remember(self):
        self.undo_stack.append(np.packbits(self.mask))
        del self.undo_stack[:-60]

    def undo(self):
        if self.undo_stack and self.stroke is None:
            bits = np.unpackbits(self.undo_stack.pop(), count=self.mask.size)
            self.mask = bits.reshape(self.mask.shape).astype(bool)
            self.rebuild()
            self.update()
            self.painted.emit()

    # ---- 繪製
    def paintEvent(self, _):
        q = QPainter(self)
        q.setRenderHints(QPainter.Antialiasing | QPainter.SmoothPixmapTransform)
        if self.img is None:
            q.setPen(QColor("#A3A19B"))
            q.setFont(QFont("Microsoft JhengHei UI", 12))
            q.drawText(self.rect(), Qt.AlignCenter, self.empty)
            return
        r = self.rect_()
        q.drawImage(r, self.img)
        if not self.editing or self.over_img is None:
            return
        q.drawImage(r, self.over_img)
        if self.mouse is not None and self.pan is None:
            k = self.brush * r.width() / self.over.shape[1]
            add = self.stroke["value"] if self.stroke else self.add
            q.setBrush(Qt.NoBrush)
            q.setPen(QPen(QColor(0, 0, 0, 170), 3.5))
            q.drawEllipse(self.mouse, k, k)
            q.setPen(QPen(QColor("#8FD0FF" if add else "#FF8A70"), 1.6))
            q.drawEllipse(self.mouse, k, k)

    # ---- 滑鼠
    def mousePressEvent(self, e):
        if self.img is None:
            return
        paint = self.editing and self.mask is not None and self.painter is not None
        if paint and e.button() in (Qt.LeftButton, Qt.RightButton) and self.stroke is None:
            self.remember()
            self.stroke = {"value": self.add if e.button() == Qt.LeftButton else not self.add, "at": None, "button": e.button()}
            self.dab(e.position())
        elif e.button() == Qt.MiddleButton or (not self.editing and e.button() == Qt.LeftButton):
            self.pan = (e.position(), self.cx, self.cy)
            self.setCursor(Qt.ClosedHandCursor)

    def mouseMoveEvent(self, e):
        self.mouse = e.position()
        if self.stroke:
            self.dab(e.position())
        elif self.pan:
            r, (p, cx, cy) = self.rect_(), self.pan
            self.cx = min(max(cx - (e.position().x() - p.x()) / r.width(), 0), 1)
            self.cy = min(max(cy - (e.position().y() - p.y()) / r.height(), 0), 1)
        self.update()

    def mouseReleaseEvent(self, e):
        if self.stroke and e.button() == self.stroke["button"]:
            self.stroke = None
            self.painted.emit()
        elif self.pan:
            self.pan = None
            self.unsetCursor()
        self.update()

    def leaveEvent(self, _):
        self.mouse = None
        self.update()

    def wheelEvent(self, e):
        if self.img is None:
            return
        p, r = e.position(), self.rect_()
        fx, fy = (p.x() - r.x()) / r.width(), (p.y() - r.y()) / r.height()      # 游標下的那一點縮放後留在原位
        self.zoom = min(max(self.zoom * 1.25 ** (e.angleDelta().y() / 120), 1), 12)
        w = self.rect_()
        self.cx = min(max(fx - (p.x() - self.width() / 2) / w.width(), 0), 1)
        self.cy = min(max(fy - (p.y() - self.height() / 2) / w.height(), 0), 1)
        if self.zoom == 1:
            self.cx = self.cy = .5
        self.update()

    def dragEnterEvent(self, e):
        if any(u.isLocalFile() for u in e.mimeData().urls()):
            e.acceptProposedAction()

    def dropEvent(self, e):
        p = next(u.toLocalFile() for u in e.mimeData().urls() if u.isLocalFile())
        self.folder_dropped.emit(p if os.path.isdir(p) else os.path.dirname(p))


# ---------------------------------------------------------------- 介面小元件
def label(text="", name=None, wrap=False):
    w = QLabel(text)
    if name:
        w.setObjectName(name)
    w.setWordWrap(wrap)
    return w


class Section(QFrame):
    def __init__(self, title):
        super().__init__(objectName="section")
        self.box = QVBoxLayout(self)
        self.box.setContentsMargins(14, 12, 14, 14)
        self.box.setSpacing(8)
        self.box.addWidget(label(title, "title"))

    def add(self, *ws):
        if len(ws) == 1:
            self.box.addWidget(ws[0])
        else:
            h = QHBoxLayout()
            h.setSpacing(8)
            for w in ws:
                h.addWidget(w)
            self.box.addLayout(h)
        return ws[0]


class Slider(QWidget):
    changed = Signal(int)

    def __init__(self, name, lo, hi, value, fmt, tip=""):
        super().__init__()
        self.fmt = fmt
        g = QGridLayout(self)
        g.setContentsMargins(0, 2, 0, 2)
        g.setVerticalSpacing(4)
        self.name, self.val = label(name), label("", "value")
        self.s = QSlider(Qt.Horizontal)
        self.s.setRange(lo, hi)
        self.s.setAccessibleName(name)
        g.addWidget(self.name, 0, 0)
        g.addWidget(self.val, 0, 1, Qt.AlignRight)
        g.addWidget(self.s, 1, 0, 1, 2)
        self.setToolTip(tip)
        self.s.valueChanged.connect(self._c)
        self.s.wheelEvent = lambda e: e.ignore()          # 捲動面板時不要誤改數值
        self.set(value)

    def _c(self, v):
        self.val.setText(self.fmt(v))
        self.changed.emit(v)

    def set(self, v):
        self.s.blockSignals(True)
        self.s.setValue(int(round(v)))
        self.s.blockSignals(False)
        self.val.setText(self.fmt(self.s.value()))

    def limit(self, hi):
        """改變上限；超過的話數值跟著縮回來，不另外發出通知。"""
        self.s.blockSignals(True)
        self.s.setMaximum(max(hi, self.s.minimum()))
        self.s.blockSignals(False)
        self.val.setText(self.fmt(self.s.value()))

    def value(self):
        return self.s.value()


class Timeline(QSlider):
    """時間軸；標出彗星效果開始和結尾效果開始的位置。"""
    marks = ()

    def paintEvent(self, e):
        super().paintEvent(e)
        n = self.maximum() - self.minimum()
        if not self.marks or n <= 0:
            return
        q = QPainter(self)
        q.setRenderHint(QPainter.Antialiasing)
        q.setPen(QPen(QColor("#8FD0FF" if self.isEnabled() else "#5C6B78"), 2.4, Qt.SolidLine, Qt.RoundCap))
        y = self.height() / 2
        for m in self.marks:
            x = 8 + (m - self.minimum()) / n * (self.width() - 16)
            q.drawLine(QPointF(x, y - 9), QPointF(x, y + 9))


class Combo(QComboBox):
    def __init__(self, items, name):
        super().__init__()
        self.setAccessibleName(name)
        for text, data in items:
            self.addItem(text, data)

    def wheelEvent(self, e):
        e.ignore()

    def pick(self, data):
        i = self.findData(data)
        if i >= 0:
            self.setCurrentIndex(i)


class QueueDialog(QDialog):
    """勾選要一次輸出的場景。rows：[(場景, 名稱, 說明, 預設勾選), …]"""
    def __init__(self, parent, rows, folder):
        super().__init__(parent)
        self.setWindowTitle("多個場景一次輸出")
        self.setMinimumWidth(520)
        v = QVBoxLayout(self)
        v.setContentsMargins(20, 18, 20, 18)
        v.setSpacing(10)
        v.addWidget(label("勾選要輸出的場景，會依序自動跑完", "title"))
        self.checks = []
        g = QGridLayout()
        g.setHorizontalSpacing(16)
        g.setVerticalSpacing(8)
        for i, (scene, name, note, on) in enumerate(rows):
            c = QCheckBox(name)
            c.setChecked(on)
            c.toggled.connect(self.sync)
            g.addWidget(c, i, 0)
            g.addWidget(label(note, "hint"), i, 1)
            self.checks.append((scene, c))
        g.setColumnStretch(1, 1)
        v.addLayout(g)
        v.addWidget(label("調整過的場景用自己的設定；還沒開過的場景沿用目前畫面上的設定，天空範圍會自動判斷。", "hint", True))
        self.folder, self.where = folder, label("", "hint", True)
        b_dir = QPushButton("更改資料夾")
        b_dir.clicked.connect(self.browse)
        h = QHBoxLayout()
        h.addWidget(self.where, 1)
        h.addWidget(b_dir)
        v.addLayout(h)
        h = QHBoxLayout()
        h.addStretch(1)
        self.b_ok, b_no = QPushButton("開始輸出", objectName="primary"), QPushButton("取消")
        self.b_ok.clicked.connect(self.accept)
        b_no.clicked.connect(self.reject)
        h.addWidget(b_no)
        h.addWidget(self.b_ok)
        v.addLayout(h)
        self.sync()

    def sync(self, *_):
        n = len(self.picked())
        self.b_ok.setEnabled(n > 0)
        self.b_ok.setText(f"開始輸出 {n} 個" if n else "開始輸出")
        self.where.setText(f"存到：{self.folder}")

    def picked(self):
        return [s for s, c in self.checks if c.isChecked()]

    def browse(self):
        d = QFileDialog.getExistingDirectory(self, "影片要存到哪裡", self.folder)
        if d:
            self.folder = os.path.normpath(d)
            self.sync()


def free_name(path):
    """檔名已經有人用時，後面加上 (2)、(3)…，不覆蓋原本的檔案。"""
    stem, ext = os.path.splitext(path)
    k = 2
    while os.path.exists(path):
        path = f"{stem} ({k}){ext}"
        k += 1
    return path


def duration(sec):
    sec = int(sec + .5)
    return f"{sec} 秒" if sec < 60 else f"{sec // 60} 分 {sec % 60:02d} 秒"


def style():
    """下拉箭頭要用圖檔，啟動時畫一張放在暫存資料夾。"""
    pm = QPixmap(48, 48)
    pm.fill(Qt.transparent)
    q = QPainter(pm)
    q.setRenderHint(QPainter.Antialiasing)
    q.setPen(QPen(QColor("#C9C6BE"), 6, Qt.SolidLine, Qt.RoundCap, Qt.RoundJoin))
    q.drawPolyline([QPointF(10, 17), QPointF(24, 31), QPointF(38, 17)])
    q.end()
    path = os.path.join(tempfile.gettempdir(), "comet_trail_arrow.png")
    pm.save(path)
    return QSS.replace("ARROW", '"' + path.replace("\\", "/") + '"')


def app_icon():
    ico = QIcon()
    for n in (16, 24, 32, 48, 64, 128, 256):
        pm = QPixmap(n, n)
        pm.fill(Qt.transparent)
        q = QPainter(pm)
        q.setRenderHint(QPainter.Antialiasing)
        k = n / 64
        q.setPen(Qt.NoPen)
        q.setBrush(QColor("#17202E"))
        q.drawRoundedRect(QRectF(0, 0, n, n), 13 * k, 13 * k)
        for x, y, L, r, c in ((45, 17, 36, 5.2, ACCENT), (24, 13, 17, 2.6, "#BFD4F2"), (53, 38, 15, 2.4, "#BFD4F2")):
            dx, dy = -.72, .69
            g = QLinearGradient(x * k, y * k, (x + dx * L) * k, (y + dy * L) * k)
            a, b = QColor(c), QColor(c)
            b.setAlpha(0)
            g.setColorAt(0, a)
            g.setColorAt(1, b)
            t = QPainterPath()
            t.moveTo((x - dy * r) * k, (y + dx * r) * k)
            t.lineTo((x + dy * r) * k, (y - dx * r) * k)
            t.lineTo((x + dx * L) * k, (y + dy * L) * k)
            t.closeSubpath()
            q.setBrush(g)
            q.drawPath(t)
            q.setBrush(QColor("#FFF6E0") if r > 4 else QColor(c))
            q.drawEllipse(QPointF(x * k, y * k), r * k, r * k)
        q.end()
        ico.addPixmap(pm)
    return ico


# ---------------------------------------------------------------- 主視窗
class Main(QMainWindow):
    nvenc_found = Signal(bool)

    def __init__(self):
        super().__init__()
        self.setWindowTitle(NAME)
        self.resize(1440, 860)
        self.store = Store()
        self.seq, self.p, self.task, self.playing, self.loading = None, Params(), None, False, False
        self.scenes, self.scene, self.info, self.ready = [], None, None, {}
        self.preview = PreviewThread(self)
        self.preview.image.connect(self.on_image)
        self.preview.busy.connect(lambda t, k, n: self.show_busy(t, k, n))
        self.preview.idle.connect(self.show_idle)
        self.preview.ended.connect(self.stop_play)
        self.preview.failed.connect(lambda m: (self.stop_play(), self.show_idle(), self.status.setText("預覽失敗：" + m)))
        self.build()
        self.preview.start()
        self.later = QTimer(self, singleShot=True, interval=120)
        self.later.timeout.connect(self.refresh)
        self.saver = QTimer(self, singleShot=True, interval=800)
        self.saver.timeout.connect(self.save)
        self.enable(False)
        self.nvenc_found.connect(self.on_nvenc)
        ff = eng.find_ffmpeg()
        if ff:
            threading.Thread(target=lambda: self.nvenc_found.emit(eng.has_nvenc(ff)), daemon=True).start()
        for key, fn in ((Qt.Key_Space, self.toggle_play), (Qt.Key_Left, lambda: self.nudge(-1)),
                        (Qt.Key_Right, lambda: self.nudge(1)), (QKeySequence.Undo, self.canvas.undo)):
            QShortcut(QKeySequence(key), self, activated=fn)

    # ---- 版面
    def build(self):
        root = QWidget()
        self.setCentralWidget(root)
        H = QHBoxLayout(root)
        H.setContentsMargins(0, 0, 0, 0)
        H.setSpacing(0)
        left = QVBoxLayout()
        left.setSpacing(0)
        H.addLayout(left, 1)
        self.canvas = Canvas()
        self.canvas.painted.connect(self.on_painted)
        self.canvas.folder_dropped.connect(self.open)
        left.addWidget(self.canvas, 1)

        bar = QWidget(objectName="bar")
        bar.setAttribute(Qt.WA_StyledBackground)
        v = QVBoxLayout(bar)
        v.setContentsMargins(16, 8, 16, 12)
        h = QHBoxLayout()
        h.setSpacing(12)
        self.b_play = QPushButton("播放")
        self.b_play.setFixedWidth(76)
        self.b_play.clicked.connect(self.toggle_play)
        self.time = Timeline(Qt.Horizontal)
        self.time.setAccessibleName("第幾張")
        self.time.valueChanged.connect(self.on_time)
        self.where = label("")
        self.where.setMinimumWidth(230)
        self.where.setAlignment(Qt.AlignRight | Qt.AlignVCenter)
        self.c_source = QCheckBox("看原圖")
        self.c_source.toggled.connect(self.schedule)
        for w in (self.b_play, self.time, self.where, self.c_source):
            h.addWidget(w, 1 if w is self.time else 0)
        v.addLayout(h)
        self.pbar = QProgressBar(textVisible=False)
        self.pbar.setFixedHeight(6)
        self.status = label("")
        self.status.setObjectName("hint")
        h2 = QHBoxLayout()
        h2.addWidget(self.status, 1)
        h2.addWidget(self.pbar, 1)
        v.addLayout(h2)
        left.addWidget(bar)

        panel = QWidget(objectName="panel")
        V = QVBoxLayout(panel)
        V.setContentsMargins(12, 12, 12, 12)
        V.setSpacing(10)
        area = QScrollArea(widgetResizable=True)
        area.setHorizontalScrollBarPolicy(Qt.ScrollBarAlwaysOff)
        area.setFixedWidth(372)
        area.setWidget(panel)
        H.addWidget(area)

        # 照片
        s = Section("照片")
        self.b_open = s.add(QPushButton("選擇資料夾"))
        self.b_open.clicked.connect(self.browse)
        self.about = s.add(label("支援 JPG、TIFF、PNG 連號照片", "hint", True))
        self.notice = s.add(label("", "notice", True))
        self.notice.hide()
        self.cb_scene = s.add(Combo([], "場景"))
        self.cb_scene.hide()
        self.cb_scene.currentIndexChanged.connect(self.on_scene)
        self.sp_a, self.sp_b = QSpinBox(), QSpinBox()
        for w, n in ((self.sp_a, "起始張"), (self.sp_b, "結束張")):
            w.setAccessibleName(n)
            w.valueChanged.connect(self.on_range)
            w.setKeyboardTracking(False)
            w.setButtonSymbols(QSpinBox.NoButtons)
            w.wheelEvent = lambda e: e.ignore()
        s.add(label("從第"), self.sp_a, label("到"), self.sp_b, label("張"))
        self.b_a, self.b_b = QPushButton("目前這張設為起點"), QPushButton("設為終點")
        self.b_a.clicked.connect(lambda: self.sp_a.setValue(self.time.value() + 1))
        self.b_b.clicked.connect(lambda: self.sp_b.setValue(self.time.value() + 1))
        s.add(self.b_a, self.b_b)
        V.addWidget(s)
        self.secs = [s]

        # 天空
        s = Section("天空範圍")
        s.add(label("星軌只加在天空。修改時，紅色部分是地景。", "hint", True))
        self.b_edit, self.b_auto = QPushButton("修改天空範圍", checkable=True), QPushButton("重新自動判斷")
        self.b_edit.toggled.connect(self.on_edit)
        self.b_auto.clicked.connect(self.auto_sky)
        s.add(self.b_edit, self.b_auto)
        self.tools = s.add(QWidget())
        tv = QVBoxLayout(self.tools)
        tv.setContentsMargins(0, 0, 0, 0)
        tv.setSpacing(8)
        self.b_sky, self.b_gnd = QPushButton("加入天空", checkable=True), QPushButton("改成地景", checkable=True)
        grp = QButtonGroup(self)
        th = QHBoxLayout()
        th.setSpacing(8)
        for b in (self.b_sky, self.b_gnd):
            grp.addButton(b)
            th.addWidget(b)
        self.b_sky.setChecked(True)
        self.b_sky.toggled.connect(lambda on: setattr(self.canvas, "add", on))
        tv.addLayout(th)
        self.s_brush = Slider("筆刷大小", 3, 200, 40, lambda v: f"{v}")
        self.s_brush.changed.connect(lambda v: (setattr(self.canvas, "brush", v), self.canvas.update()))
        tv.addWidget(self.s_brush)
        self.c_snap = QCheckBox("自動貼齊邊緣")
        self.c_snap.setChecked(True)
        self.c_snap.setToolTip("只塗到和筆刷中心顏色相近的部分，不會超出山稜或樹枝")
        self.c_snap.toggled.connect(lambda on: setattr(self.canvas, "snap", on))
        self.b_undo = QPushButton("復原")
        self.b_undo.clicked.connect(self.canvas.undo)
        tu = QHBoxLayout()
        tu.addWidget(self.c_snap, 1)
        tu.addWidget(self.b_undo)
        tv.addLayout(tu)
        tv.addWidget(label("在畫面上塗抹修改，右鍵效果相反。滾輪縮放，按住中鍵移動畫面。", "hint", True))
        self.tools.hide()
        self.s_margin = s.add(Slider("星軌離地景的距離", 0, 80, 0, lambda v: "緊貼" if v == 0 else f"{v} px",
                                     "調大可以避開地景邊緣的光暈"))
        V.addWidget(s)
        self.secs.append(s)

        # 尾巴
        s = Section("彗星尾巴")
        self.s_tail = s.add(Slider("尾巴長度", 5, 300, 56, self.fmt_tail, "尾巴亮度降到 10% 所需的張數"))
        self.c_inf = s.add(QCheckBox("不變淡（星軌一直累積）"))
        self.s_str = s.add(Slider("尾巴亮度", 30, 200, 100, lambda v: f"{v}%"))
        self.s_thr = s.add(Slider("星光門檻", 2, 30, 5, lambda v: f"{v}",
                                  "比周圍天空亮多少才算星星。調高可去除雜訊，調低可保留更暗的星"))
        s.add(label("天空有雜點就調高門檻；想看到更多暗星就調低。", "hint", True))
        V.addWidget(s)
        self.secs.append(s)

        # 開頭與結尾
        s = Section("開頭與結尾")
        self.s_intro = s.add(Slider("開頭單純縮時", 0, 100, 0, lambda v: "不用" if v == 0 else f"前 {v / 10:.1f} 秒",
                                    "這段時間是一般的縮時，結束後星星才開始長出尾巴"))
        self.cb_outro = Combo([("照常結束", "none"), ("尾巴收回成星點", "shrink"), ("累積成完整星軌", "full")], "結尾效果")
        s.add(label("結尾"), self.cb_outro)
        s.box.itemAt(s.box.count() - 1).layout().setStretch(1, 1)
        self.s_outro = s.add(Slider("結尾長度", 5, 100, 30, lambda v: f"最後 {v / 10:.1f} 秒"))
        self.s_hold = s.add(Slider("最後定格", 0, 50, 10, lambda v: "不用" if v == 0 else f"{v / 10:.1f} 秒",
                                   "播到最後一張後停住的時間"))
        V.addWidget(s)
        self.secs.append(s)

        # 飛機
        s = Section("飛機和衛星")
        self.c_clean = s.add(QCheckBox("去除飛機和衛星，保留流星"))
        self.c_clean.toggled.connect(self.on_clean)
        self.clean_info = s.add(label("", "hint", True))
        V.addWidget(s)
        self.secs.append(s)

        # 去閃
        s = Section("天空去閃")
        self.cb_flick = s.add(Combo([("關閉", "off"), ("整片天空", "all"), ("只處理左半邊", "left"),
                                     ("只處理右半邊", "right")], "天空去閃範圍"))
        s.add(label("拉平光害或曝光造成的忽明忽暗。緊鄰天空的地景會跟著微調，免得出現接縫。", "hint", True))
        V.addWidget(s)
        self.secs.append(s)

        # 輸出
        s = Section("輸出")
        g = QGridLayout()
        g.setSpacing(8)
        self.cb_aspect = Combo([("16:9", "16:9"), ("直式 9:16", "9:16"), ("原始比例", "orig")], "畫面比例")
        self.cb_size = Combo([("4K（3840）", 3840), ("1080p（1920）", 1920)], "解析度")
        self.cb_fps = Combo([(k, k) for k in eng.FPS], "每秒張數")
        self.cb_fps.pick("29.97")
        self.cb_codec = Combo([("H.264（相容性最好）", "libx264"), ("H.265（檔案較小）", "libx265")], "編碼")
        self.cb_q = Combo([("高", 16), ("標準", 20), ("較小檔案", 24)], "畫質")
        for i, (n, w) in enumerate((("畫面比例", self.cb_aspect), ("解析度", self.cb_size), ("每秒張數", self.cb_fps),
                                    ("編碼", self.cb_codec), ("畫質", self.cb_q))):
            g.addWidget(label(n), i, 0)
            g.addWidget(w, i, 1)
        g.setColumnStretch(1, 1)
        s.box.addLayout(g)
        self.s_crop = s.add(Slider("上下裁切位置", 0, 100, 50,
                                   lambda v: "最上" if v == 0 else "最下" if v == 100 else "置中" if v == 50 else f"{v}%"))
        self.s_cropx = s.add(Slider("左右裁切位置", 0, 100, 50,
                                    lambda v: "最左" if v == 0 else "最右" if v == 100 else "置中" if v == 50 else f"{v}%"))
        self.length = s.add(label("", "hint", True))
        self.b_export = s.add(QPushButton("輸出影片", objectName="primary"))
        self.b_export.clicked.connect(self.export)
        self.b_queue = s.add(QPushButton("多個場景一次輸出…"))
        self.b_queue.clicked.connect(self.queue)
        self.b_still = s.add(QPushButton("把目前這張存成圖片"))
        self.b_still.clicked.connect(self.export_still)
        V.addWidget(s)
        self.secs.append(s)
        V.addStretch(1)
        self.cache_info, self.b_cache = label("", "hint", True), QPushButton("清除快取")
        self.b_cache.setToolTip("清掉記住的預覽。原照片和設定不受影響，只是下次開啟要重讀")
        self.b_cache.clicked.connect(lambda: (cache.clear(), self.show_cache()))
        h = QHBoxLayout()
        h.setContentsMargins(4, 0, 0, 0)
        h.addWidget(self.cache_info, 1)
        h.addWidget(self.b_cache)
        V.addLayout(h)
        self.show_cache()

        self.b_cancel = QPushButton("取消")
        self.b_cancel.clicked.connect(self.cancel_task)
        self.b_cancel.hide()
        h2.addWidget(self.b_cancel)

        for w in (self.s_margin, self.s_intro, self.s_outro, self.s_hold, self.s_tail, self.s_str, self.s_thr, self.s_crop,
                  self.s_cropx):
            w.changed.connect(self.on_param)
        self.c_inf.toggled.connect(self.on_param)
        for w in (self.cb_flick, self.cb_outro, self.cb_aspect, self.cb_size, self.cb_fps, self.cb_codec, self.cb_q):
            w.currentIndexChanged.connect(self.on_param)

    def fmt_tail(self, v):
        return f"{v} 張 · {v / self.rate():.1f} 秒"

    def rate(self):
        """每秒張數。"""
        return rate_of(self.cb_fps.currentData()) if hasattr(self, "cb_fps") else 30

    def show_cache(self):
        n = cache.total()
        self.b_cache.setVisible(n > 0)
        self.cache_info.setText(f"讀過的照片已記住，下次直接開（{n / 1e9:.1f} GB）" if n else "")

    # ---- 狀態
    def enable(self, on):
        for s in self.secs[1:]:
            s.setEnabled(on)
        for w in (self.b_play, self.time, self.c_source, self.cb_scene, self.sp_a, self.sp_b, self.b_a, self.b_b):
            w.setEnabled(on)
        if on:
            self.sync()

    def sync(self):
        """互相影響的控制項。"""
        self.s_tail.setEnabled(not self.p.infinite)
        g = self.seq.geometry(self.p)
        p, (x0, y0, x1, y1) = self.p, g.box
        self.s_crop.setVisible(p.aspect != "orig" and y1 - y0 < self.seq.src[1] - 1)
        self.s_cropx.setVisible(p.aspect == "9:16" and x1 - x0 < self.seq.src[0] - 1)
        for w in (self.s_outro, self.s_hold):
            w.setVisible(p.outro != "none")
        grow = p.outro == "full" and p.infinite                # 本來就一直累積，結尾沒有東西要長
        self.s_outro.setEnabled(not grow)
        n = p.end - p.start + 1
        fps = self.rate()
        self.time.marks = [p.begin] * bool(p.intro) + [p.end - p.outro_len] * bool(p.outro_len and not grow)
        self.time.update()
        w, h = eng.out_size(self.seq, p, self.cb_size.currentData())
        extra = [f"前 {p.intro / fps:.1f} 秒單純縮時"] * bool(p.intro) + [f"最後定格 {p.hold / fps:.1f} 秒"] * bool(p.hold)
        if p.aspect == "9:16" and h > (y1 - y0) * 1.1:
            extra.append("比原照片裁切後還大，畫面是放大的")
        self.length.setText(f"{w}×{h} · {n} 張 · {(n + p.hold) / fps:.1f} 秒" + (f"（{'，'.join(extra)}）" if extra else ""))
        found = self.info.get("planes") if self.info else None
        self.clean_info.setText(f"這段有 {len(found)} 張拍到飛機或衛星，已用前一張同位置的實拍畫面補上。" if p.clean and found
                                else "這段沒有找到飛機或衛星。" if p.clean and found is not None
                                else "連續好幾張沿直線移動的是飛機；只出現在一張的流星會留著。")
        self.s_tail.val.setText(self.fmt_tail(self.s_tail.value()))

    def show_busy(self, text, k=0, n=0):
        self.pbar.setRange(0, n)
        self.pbar.setValue(k)
        self.pbar.show()
        self.status.setText(f"{text}…" + (f" {k}/{n}" if n else ""))

    def show_idle(self, text=""):
        if self.task is None:
            self.pbar.hide()
            self.status.setText(text)

    def error(self, text):
        QMessageBox.warning(self, NAME, text)

    def on_nvenc(self, ok):
        if ok:
            self.cb_codec.blockSignals(True)
            self.cb_codec.addItem("H.264（NVIDIA 加速）", "h264_nvenc")
            if self.seq is not None:
                self.cb_codec.pick(self.saved.get("codec", "libx264"))
            self.cb_codec.blockSignals(False)

    # ---- 開啟照片
    def browse(self):
        d = QFileDialog.getExistingDirectory(self, "選擇縮時照片的資料夾", self.store.data.get("last", ""))
        if d:
            self.open(d)

    def open(self, folder):
        if self.task is not None:
            return
        self.save()
        self.stop_play()
        try:
            seq = eng.Sequence(folder)
        except Exception as e:
            return self.error(str(e))
        self.preview.request("release")
        self.enable(False)
        self.b_open.setEnabled(False)
        self.canvas.img, self.canvas.empty = None, "正在讀取照片…"
        self.canvas.update()
        saved = self.store.folder(folder)

        def work(progress, cancel):
            seq.analyze(lambda k, n: progress(k, n, -1.0, "讀取照片"), cancel)
            progress(0, 0, -1.0, "分辨場景")
            scenes = seq.split_scenes(cancel)
            if len(scenes) > 1:
                scenes.append((0, len(seq) - 1))
            pick = next((c for c in scenes if self.key(seq, c) == saved.get("scene")), None)
            pick = pick or max(scenes[:-1] or scenes, key=lambda c: c[1] - c[0])
            return seq, scenes, pick, self.prepare(seq, pick, self.scene_store(seq, pick), progress, cancel)

        self.run_task(work, "讀取照片", self.opened)

    @staticmethod
    def key(seq, scene):
        return "|".join(os.path.basename(seq.files[i]) for i in scene)

    def prepare(self, seq, scene, saved, progress, cancel):
        """（背景執行）找出這個場景的天空範圍、相機穩定的區間，需要時再找飛機。"""
        med, auto, stars = seq.find_sky(*scene, lambda k, n: progress(k, n, -1.0, "分離天空與地景"), cancel)
        old = self.store.load_mask(self.store.mask_path(seq.folder, self.key(seq, scene)), auto.sky.shape) \
            if saved.get("mask") else None
        mask = auto if old is None else SkyMask(old, edited=True)
        progress(0, 0, -1.0, "檢查相機位置")
        info = {"med": med, "auto": auto, "mask": mask, "on_disk": mask, "stars": stars, "painter": skymask.Painter(med),
                "stable": seq.stable_range(*scene, med, mask, cancel)}
        if saved.get("params", {}).get("clean"):
            self.add_planes(seq, scene, info, progress, cancel)
        return info

    @staticmethod
    def stale(info):
        """還沒找過飛機，或找過之後天空範圍又多了一塊。"""
        return info.get("planes") is None or \
            np.count_nonzero(info["mask"].sky & ~info["seen"]) > .002 * info["seen"].size

    @classmethod
    def add_planes(cls, seq, scene, info, progress, cancel):
        """（背景執行）需要時才找，找過就沿用。"""
        if cls.stale(info):
            mask = info["mask"]
            found = seq.find_planes(*scene, mask, lambda k, n: progress(k, n, -1.0, "尋找飛機和衛星"), cancel)
            info["planes"], info["seen"] = found, mask.sky
        return info["planes"]

    @staticmethod
    def scene_params(seq, scene, info, saved):
        """一個場景存下來的設定 → Params（秒數另外用 timed 換算）。"""
        (lo, hi), (a, b, _) = scene, info["stable"]
        known = {k: v for k, v in saved.get("params", {}).items() if k in Params.__dataclass_fields__ and k not in DERIVED}
        p = Params(**known, start=a, end=b, sky=info["mask"], planes=info.get("planes"))
        if seq.src[0] / seq.src[1] > 16 / 9 + .01 and p.aspect == "16:9":
            p.aspect = "orig"
        names = [os.path.basename(f) for f in seq.files]
        if saved.get("first") in names and saved.get("last") in names:
            p.start = min(max(names.index(saved["first"]), lo), hi - 1)
            p.end = min(max(names.index(saved["last"]), p.start + 1), hi)
        return p

    def scene_store(self, seq, scene, create=False):
        d = self.store.folder(seq.folder)
        k = self.key(seq, scene)
        if create:
            return d.setdefault("scenes", {}).setdefault(k, {})
        got = d.get("scenes", {}).get(k)
        if got is None and "params" in d:                      # 上一版的設定：沿用給包含那段照片的場景
            names = [os.path.basename(f) for f in seq.files[scene[0]:scene[1] + 1]]
            got = d if d.get("first") in names and d.get("last") in names else None
        return got or {}

    def opened(self, r):
        self.seq, self.scenes, scene, info = r
        self.ready = {scene: info}
        self.store.data["last"] = self.seq.folder
        n, many = len(self.seq), len(self.scenes) > 1
        self.loading = True
        self.cb_scene.clear()
        for i, (a, b) in enumerate(self.scenes):
            whole = many and i == len(self.scenes) - 1
            self.cb_scene.addItem(f"全部 {n} 張（不分場景）" if whole else f"場景 {i + 1}：第 {a + 1}–{b + 1} 張", (a, b))
        self.cb_scene.setCurrentIndex(self.scenes.index(scene))
        self.cb_scene.setVisible(many)
        self.loading = False
        self.b_queue.setVisible(many)
        new = self.seq.reread
        self.about.setText(f"{self.seq.folder}\n{n} 張 · {self.seq.src[0]}×{self.seq.src[1]}"
                           + (" · 讀過了，直接開啟" if new == 0 else f" · {new} 張有變動，已重讀" if new < n else ""))
        self.show_cache()
        self.use_scene(scene)

    def on_scene(self, i):
        if self.loading or self.seq is None or i < 0:
            return
        self.save()
        self.stop_play()
        self.later.stop()
        scene = tuple(self.scenes[i])
        if scene in self.ready:
            return self.use_scene(scene)
        old = self.scene
        self.enable(False)
        self.b_open.setEnabled(False)
        seq = self.seq

        def done(info):
            self.ready[scene] = info
            self.use_scene(scene)

        def back():                                            # 取消：選單回到原本的場景
            self.loading = True
            self.cb_scene.setCurrentIndex(self.scenes.index(old))
            self.loading = False

        self.run_task(lambda progress, cancel: self.prepare(seq, scene, self.scene_store(seq, scene), progress, cancel),
                      "分離天空與地景", done, back)

    def use_scene(self, scene):
        """把介面切到這個場景：套用它自己的天空範圍和設定。"""
        seq, info = self.seq, self.ready[scene]
        self.scene, self.info = scene, info
        lo, hi = scene
        a, b, mid = info["stable"]
        saved = self.scene_store(seq, scene)
        p = self.scene_params(seq, scene, info, saved)
        msg = []
        if len(self.scenes) > 1:
            msg.append(f"這個資料夾有 {len(self.scenes) - 1} 個不同場景，已經分開，各有自己的天空範圍。可以一個一個輸出，也可以按「多個場景一次輸出」。")
        if a > lo or b < hi:
            what = "、".join(t for t in (f"前 {a - lo} 張" if a > lo else "", f"最後 {hi - b} 張" if b < hi else "") if t)
            msg.append(f"{what}的相機位置和其他張不同，" + ("已經略過。想保留的話可以改下面的張數。" if (p.start, p.end) == (a, b)
                       else f"建議用第 {a + 1} 到 {b + 1} 張，星軌才不會錯位。"))
        if mid:
            msg.append(f"中間有 {mid} 張的相機位置偏移，那幾張的星軌可能會錯位。")
        if not info["stars"]:
            msg.append("這段幾乎看不到星星，天空範圍是依輪廓判斷的，請檢查一下。")
        if seq.skipped:
            s = seq.skipped
            msg.append(f"略過 {len(s)} 個不是同一組編號的檔案：{s[0]}" + (" 等" if len(s) > 1 else "") + "。")
        self.notice.setText("\n".join(msg))
        self.notice.setVisible(bool(msg))
        self.p = p
        self.loading = True
        for w in (self.sp_a, self.sp_b):
            w.setRange(lo + 1, hi + 1)
        self.sp_a.setValue(p.start + 1)
        self.sp_b.setValue(p.end + 1)
        self.time.setRange(lo, hi)
        self.time.setValue(min(p.start + 2 * p.tail, (p.start + p.end) // 2))
        self.s_margin.set(p.margin)
        self.s_tail.set(p.tail)
        self.c_inf.setChecked(p.infinite)
        self.s_str.set(p.strength * 100)
        self.s_thr.set(p.threshold)
        self.s_crop.set(p.crop * 100)
        self.s_cropx.set(p.cropx * 100)
        self.c_clean.setChecked(p.clean)
        self.cb_outro.pick(p.outro)
        self.cb_flick.pick(p.deflicker)
        self.cb_aspect.model().item(0).setEnabled(seq.src[0] / seq.src[1] <= 16 / 9 + .01)      # 比 16:9 還寬的照片不裁成 16:9
        self.cb_aspect.pick(p.aspect)
        if seq.src[0] < 3000:
            self.cb_size.pick(1920)
        self.saved = saved
        self.s_intro.limit(10 ** 6)            # 先放寬，等每秒張數設定好再依片長限制
        self.s_intro.set(float(saved.get("intro", 0)) * 10)
        self.s_outro.set(float(saved.get("outro_sec", 3)) * 10)
        self.s_hold.set(float(saved.get("hold_sec", 1)) * 10)
        for w, k in ((self.cb_size, "size"), (self.cb_fps, "fps"), (self.cb_codec, "codec"), (self.cb_q, "crf")):
            if k in saved:
                w.pick(saved[k])
        self.loading = False
        c = self.canvas
        c.geo, c.painter = seq.geometry(p), info["painter"]
        c.undo_stack.clear()
        c.zoom, c.cx, c.cy = 1.0, .5, .5
        c.set_mask(p.sky.sky)
        self.enable(True)
        self.show_where(self.time.value())
        self.on_param()

    # ---- 參數變更
    def on_param(self, *_):
        if self.loading or self.seq is None:
            return
        self.p = replace(self.p, margin=self.s_margin.value(), tail=self.s_tail.value(), infinite=self.c_inf.isChecked(),
                         strength=self.s_str.value() / 100, threshold=float(self.s_thr.value()),
                         crop=self.s_crop.value() / 100, cropx=self.s_cropx.value() / 100,
                         deflicker=self.cb_flick.currentData(), aspect=self.cb_aspect.currentData(),
                         outro=self.cb_outro.currentData(), clean=self.c_clean.isChecked(), planes=self.info.get("planes"))
        self.refit()
        self.canvas.geo = self.seq.geometry(self.p)
        self.canvas.rebuild()
        self.canvas.update()
        self.schedule()

    def refit(self):
        """張數或每秒張數變了，開頭和結尾的秒數上限與對應張數也要重算。"""
        self.s_intro.limit(int((self.p.end - self.p.start) / self.rate() * 10))
        self.p = timed(self.p, self.rate(), self.s_intro.value() / 10, self.s_outro.value() / 10, self.s_hold.value() / 10)
        self.sync()
        self.show_where(self.time.value())

    def on_clean(self, on):
        if self.loading or self.seq is None:
            return
        if on and self.stale(self.info):
            return self.find_planes()
        self.on_param()

    def find_planes(self):
        self.stop_play()
        self.later.stop()
        self.enable(False)
        self.b_open.setEnabled(False)
        seq, scene, info = self.seq, self.scene, self.info

        def done(_):
            self.enable(True)
            self.on_param()

        def back():                            # 取消：當作沒有勾選
            self.loading = True
            self.c_clean.setChecked(False)
            self.loading = False
            self.p = replace(self.p, clean=False)

        self.run_task(lambda progress, cancel: self.add_planes(seq, scene, info, progress, cancel), "尋找飛機和衛星", done, back)

    def on_range(self, *_):
        if self.loading or self.seq is None:
            return
        a, b = self.sp_a.value() - 1, self.sp_b.value() - 1
        if a >= b:                             # 兩端至少差一張，動到哪邊就讓另一邊讓開
            lo, hi = self.scene
            if self.sender() is self.sp_a:
                a = min(a, hi - 1)
                b = a + 1
            else:
                b = max(b, lo + 1)
                a = b - 1
            self.loading = True
            self.sp_a.setValue(a + 1)
            self.sp_b.setValue(b + 1)
            self.loading = False
        self.p = replace(self.p, start=a, end=b)
        self.refit()
        self.schedule()

    def on_painted(self):
        self.set_sky(SkyMask(self.canvas.mask.copy(), edited=True))

    def set_sky(self, mask):
        self.info["mask"] = mask
        self.p = replace(self.p, sky=mask)
        self.schedule()

    def on_edit(self, on):
        self.canvas.editing = on
        self.tools.setVisible(on)
        self.b_edit.setText("完成修改" if on else "修改天空範圍")
        self.canvas.update()
        if not on and self.seq is not None and self.task is None and self.p.clean and self.stale(self.info):
            self.find_planes()                 # 天空多了一塊，那裡的飛機也要找

    def auto_sky(self):
        self.canvas.remember()                 # 可以用「復原」拿回手動修改的版本
        self.canvas.set_mask(self.info["auto"].sky)
        self.b_edit.setChecked(True)
        self.canvas.update()
        self.set_sky(self.info["auto"])

    # ---- 預覽
    def schedule(self, *_):
        if self.seq is None or self.loading:
            return
        self.stop_play()
        self.later.start()
        self.saver.start()

    def refresh(self):
        if self.seq is None or self.task is not None:
            return
        self.preview.request("source" if self.c_source.isChecked() else "still", self.seq, self.p, self.time.value())

    def on_time(self, i):
        self.show_where(i)
        if not self.loading:
            self.schedule()

    def show_where(self, i):
        if self.seq is not None:
            out = "（不輸出）" if not self.p.start <= i <= self.p.end else "（單純縮時）" if i < self.p.begin \
                else "（結尾）" if self.p.closing(i) > 0 else ""
            self.where.setText(f"第 {i + 1} / {len(self.seq)} 張{out} · {os.path.basename(self.seq.files[i])}")

    def on_image(self, img, i, playing):
        if playing and not self.playing or self.seq is None:
            return
        self.canvas.img = img
        self.canvas.update()
        if playing:
            self.time.blockSignals(True)
            self.time.setValue(i)
            self.time.blockSignals(False)
            self.show_where(i)

    def nudge(self, d):
        if self.time.isEnabled():
            self.time.setValue(self.time.value() + d)

    def toggle_play(self):
        if self.playing:
            self.stop_play()
            self.refresh()
        elif self.b_play.isEnabled():
            self.playing = True
            self.b_play.setText("暫停")
            self.later.stop()
            self.preview.request("play", self.seq, self.p, self.time.value(), self.rate())

    def stop_play(self):
        if self.playing:
            self.playing = False
            self.b_play.setText("播放")
            self.preview.request("stop")

    # ---- 長工作
    def run_task(self, fn, text, done, undo=None):
        t = self.task = Task(fn, self)
        self.b_cancel.show()
        self.b_cancel.setEnabled(True)
        self.show_busy(text)

        def finish(then=None):
            self.task = None
            self.b_cancel.hide()
            self.b_open.setEnabled(True)
            self.show_idle()
            if then:
                then()

        def back():                            # 取消或失敗：回到原本那組照片
            if undo:
                undo()
            if self.seq is not None:
                self.enable(True)
                self.refresh()
            else:
                self.canvas.empty = EMPTY
                self.canvas.update()

        t.progress.connect(lambda k, n, eta, stage: self.show_busy((stage or text) + (f"（約剩 {duration(eta)}）" if eta >= 0 and k > 8 else ""), k, n))
        t.done.connect(lambda r: finish(lambda: done(r)))
        t.cancelled.connect(lambda: finish(lambda: (back(), self.status.setText("已取消"))))
        t.failed.connect(lambda m: finish(lambda: (back(), self.error(m))))
        t.start()

    def cancel_task(self):
        if self.task:
            self.b_cancel.setEnabled(False)
            self.status.setText("正在取消…")
            self.task.cancel.set()

    def out_path(self, scene, p, ext, extra="", folder=None):
        base = os.path.abspath(self.seq.folder)
        kind = "累積星軌" if p.infinite else "彗星尾巴"
        i = self.scenes.index(scene)
        part = f"_場景{i + 1}" if len(self.scenes) > 1 and i < len(self.scenes) - 1 else ""
        tall = "_直式" if p.aspect == "9:16" else ""
        return os.path.join(folder or os.path.dirname(base), f"{os.path.basename(base)}{part}_{kind}{tall}{extra}{ext}")

    @staticmethod
    def video_tag(size, fps):
        return f"_{'4K' if size == 3840 else '1080p'}_{fps}"

    def with_planes(self, seq, scene, info, p, progress, cancel):
        """（背景執行）輸出前確認飛機線是最新的。"""
        return replace(p, planes=self.add_planes(seq, scene, info, progress, cancel)) if p.clean else p

    def begin_export(self):
        self.stop_play()
        self.later.stop()
        self.preview.request("release")        # 把記憶體讓給 4K 處理
        self.enable(False)
        self.b_open.setEnabled(False)

    def export(self):
        if not eng.find_ffmpeg():
            return self.error("找不到 ffmpeg.exe，沒辦法輸出影片。請把 ffmpeg.exe 放在程式旁邊。")
        name = self.out_path(self.scene, self.p, ".mp4", self.video_tag(self.cb_size.currentData(), self.cb_fps.currentData()))
        out, _ = QFileDialog.getSaveFileName(self, "輸出影片", name, "MP4 影片 (*.mp4)")
        if not out:
            return
        if not out.lower().endswith(".mp4"):
            out += ".mp4"
        self.start_export(out)

    def start_export(self, out):
        self.save()
        self.begin_export()
        seq, scene, info, p = self.seq, self.scene, self.info, self.p
        w, fps, codec, crf = (c.currentData() for c in (self.cb_size, self.cb_fps, self.cb_codec, self.cb_q))
        self.run_task(lambda prog, cancel: eng.export_video(seq, self.with_planes(seq, scene, info, p, prog, cancel), w, out,
                                                            fps, codec, crf, prog, cancel), "輸出影片", self.exported)

    # ---- 多個場景排隊輸出
    def queue(self):
        if not eng.find_ffmpeg():
            return self.error("找不到 ffmpeg.exe，沒辦法輸出影片。請把 ffmpeg.exe 放在程式旁邊。")
        self.save()
        names = {os.path.basename(f): i for i, f in enumerate(self.seq.files)}
        rows = []
        for i, (a, b) in enumerate(self.scenes[:-1]):
            own = self.scene_store(self.seq, (a, b))
            if own.get("first") in names and own.get("last") in names:
                a, b = max(a, names[own["first"]]), min(b, names[own["last"]])
            sec = (b - a + 1) / rate_of(own.get("fps", self.cb_fps.currentData()))
            rows.append((self.scenes[i], f"場景 {i + 1}", f"第 {a + 1}–{b + 1} 張 · {sec:.1f} 秒 · "
                         + ("自己的設定" if own.get("params") else "沿用目前的設定"), sec >= 1))
        d = QueueDialog(self, rows, os.path.dirname(os.path.abspath(self.seq.folder)))
        if d.exec() == QDialog.Accepted:
            self.start_queue(d.picked(), d.folder)

    def start_queue(self, scenes, folder):
        self.save()
        self.begin_export()
        seq, ready = self.seq, dict(self.ready)
        now = {k: v for k, v in self.scene_store(seq, self.scene).items() if k not in ("first", "last", "mask")}
        jobs = []
        for c in scenes:
            own = self.scene_store(seq, c)
            jobs.append((c, copy.deepcopy(own if own.get("params") else now), not own.get("params")))

        def work(progress, cancel):
            out = []
            for k, (c, st, new) in enumerate(jobs):
                def step(a, n, eta=-1.0, text="", head=f"（{k + 1}/{len(jobs)}）場景 {self.scenes.index(c) + 1}："):
                    progress(a, n, eta, head + (text or "輸出影片"))

                try:
                    info = ready.get(c) or self.prepare(seq, c, st, step, cancel)
                    p = timed(self.scene_params(seq, c, info, st), rate_of(st["fps"]), st.get("intro", 0),
                              st.get("outro_sec", 3), st.get("hold_sec", 1))
                    p = self.with_planes(seq, c, info, p, step, cancel)
                    path = free_name(self.out_path(c, p, ".mp4", self.video_tag(st["size"], st["fps"]), folder))
                    eng.export_video(seq, p, st["size"], path, st["fps"], st["codec"], st["crf"], step, cancel)
                    if new:                    # 記下這次用的設定，之後打開這個場景看到的就是輸出的樣子
                        name = lambda i: os.path.basename(seq.files[i])
                        st.update(first=name(p.start), last=name(p.end))
                    out.append((c, st if new else None, path, None))
                except Cancelled:
                    return out, True
                except Exception as e:         # 一個場景失敗，其他照跑
                    traceback.print_exc()
                    out.append((c, None, None, str(e) or type(e).__name__))
            return out, False

        self.run_task(work, "輸出影片", lambda r: self.queued(*r, len(jobs)))

    def queued(self, out, stopped, n):
        for c, st, path, _ in out:
            if st is not None:
                self.scene_store(self.seq, c, create=True).update(st)
        self.store.save()
        self.enable(True)
        self.refresh()
        good = [path for _, _, path, _ in out if path]
        text = [f"已取消，完成了 {len(good)} / {n} 個場景" if stopped else f"完成 {len(good)} / {n} 個場景"]
        text += [f"{os.path.basename(f)}（{os.path.getsize(f) / 1e6:.0f} MB）" for f in good]
        text += [f"場景 {self.scenes.index(c) + 1} 失敗：{e}" for c, _, _, e in out if e]
        m = QMessageBox(QMessageBox.Warning if any(e for *_, e in out) else QMessageBox.Information, NAME, "\n".join(text), parent=self)
        b_dir = m.addButton("開啟資料夾", QMessageBox.ActionRole) if good else None
        m.addButton("關閉", QMessageBox.RejectRole)
        m.exec()
        if good and m.clickedButton() is b_dir:
            os.startfile(os.path.dirname(good[0]))

    def export_still(self):
        i = self.time.value()
        if not self.p.start <= i <= self.p.end:
            return self.error("這張不在輸出範圍內，請先選範圍內的照片。")
        stem = os.path.splitext(os.path.basename(self.seq.files[i]))[0]
        out, _ = QFileDialog.getSaveFileName(self, "存成圖片", self.out_path(self.scene, self.p, ".jpg", "_" + stem),
                                             "JPEG (*.jpg);;PNG (*.png);;TIFF (*.tif)")
        if not out:
            return
        if not os.path.splitext(out)[1]:
            out += ".jpg"
        self.begin_export()
        seq, scene, info, p = self.seq, self.scene, self.info, self.p

        def work(prog, cancel):
            a = eng.still(seq, self.with_planes(seq, scene, info, p, prog, cancel), i, cancel=cancel, progress=prog)
            kw = {"quality": 96, "subsampling": 0} if out.lower().endswith((".jpg", ".jpeg")) else {}
            eng.Image.fromarray(a).save(out, **kw)
            return out

        self.run_task(work, "製作圖片", self.exported)

    def exported(self, out):
        self.enable(True)
        self.refresh()
        m = QMessageBox(QMessageBox.Information, NAME, f"完成：{os.path.basename(out)}\n{os.path.getsize(out) / 1e6:.0f} MB",
                        parent=self)
        b_open = m.addButton("開啟檔案", QMessageBox.AcceptRole)
        b_dir = m.addButton("開啟資料夾", QMessageBox.ActionRole)
        m.addButton("關閉", QMessageBox.RejectRole)
        m.exec()
        if m.clickedButton() is b_open:
            os.startfile(out)
        elif m.clickedButton() is b_dir:
            os.startfile(os.path.dirname(out))

    # ---- 儲存與關閉
    def save(self):
        if self.seq is None or self.loading or self.scene is None:
            return
        root = self.store.folder(self.seq.folder)
        for k in ("params", "first", "last", "size", "fps", "codec", "crf"):        # 上一版的格式
            root.pop(k, None)
        root["scene"] = self.key(self.seq, self.scene)
        d = self.scene_store(self.seq, self.scene, create=True)
        prm = {k: getattr(self.p, k) for k in Params.__dataclass_fields__ if k not in DERIVED}
        name = lambda i: os.path.basename(self.seq.files[i])
        d.update(params=prm, intro=self.s_intro.value() / 10, outro_sec=self.s_outro.value() / 10,
                 hold_sec=self.s_hold.value() / 10, first=name(self.p.start), last=name(self.p.end), size=self.cb_size.currentData(),
                 fps=self.cb_fps.currentData(), codec=self.cb_codec.currentData(), crf=self.cb_q.currentData())
        path = self.store.mask_path(self.seq.folder, root["scene"])
        if not self.p.sky.edited:
            d.pop("mask", None)
        elif self.info.get("on_disk") is not self.p.sky:       # 這份修改還沒寫進檔案
            if self.store.save_mask(path, self.p.sky.sky):
                d["mask"], self.info["on_disk"] = True, self.p.sky
        self.store.save()

    def closeEvent(self, e):
        if self.task is not None:
            if QMessageBox.question(self, NAME, "工作還沒完成，要取消並關閉嗎？") != QMessageBox.Yes:
                return e.ignore()
            if self.task:
                self.task.cancel.set()
                self.task.wait(15000)
        self.save()
        self.preview.shutdown()


def main():
    eng.full_speed()
    ctypes.windll.shell32.SetCurrentProcessExplicitAppUserModelID("comet.startrail")
    app = QApplication(sys.argv)
    app.setStyle("Fusion")
    app.setStyleSheet(style())
    app.setWindowIcon(app_icon())
    w = Main()
    w.show()
    arg = next((a for a in sys.argv[1:] if os.path.isdir(a)), None)
    if arg:
        w.open(arg)
    sys.exit(app.exec())


if __name__ == "__main__":
    main()
