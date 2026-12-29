"""彗星星軌的影像處理核心。

只使用實際拍到的像素：每個位置取「目前為止最亮的星光」，舊星光逐張變淡，形成彗星尾巴。
不補幀、不補洞、不生成任何內容；天空範圍以外的地景維持當張照片原樣。
"""
import collections, ctypes, math, os, re, subprocess, sys, threading, time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field

import cv2
import numpy as np
from PIL import Image, ImageOps

import movers
import skymask
from cache import Cache
from skymask import SkyMask

cv2.setNumThreads(1)                       # 平行化由自己的執行緒池負責
Image.MAX_IMAGE_PIXELS = None
LUM = np.array([.2126, .7152, .0722], np.float32)
EXTS = (".jpg", ".jpeg", ".tif", ".tiff", ".png")
PREVIEW = 4                                # 預覽倍率（480 格 × 4 = 1920 px）
NOWIN = 0x08000000                         # CREATE_NO_WINDOW


def full_speed(handle=None):
    """請 Windows 不要因為程式在背景就降速（省電用的 EcoQoS，實測會慢三倍）。"""
    class State(ctypes.Structure):
        _fields_ = [("version", ctypes.c_ulong), ("control", ctypes.c_ulong), ("state", ctypes.c_ulong)]
    try:
        k = ctypes.windll.kernel32
        k.GetCurrentProcess.restype = ctypes.c_void_p
        st = State(1, 1, 0)
        k.SetProcessInformation(ctypes.c_void_p(handle or k.GetCurrentProcess()), 4, ctypes.byref(st), ctypes.sizeof(st))
    except (AttributeError, OSError):
        pass


class Cancelled(Exception):
    pass


# ---------------------------------------------------------------- 參數
@dataclass
class Params:
    start: int = 0                         # 照片索引（從 0 起算，含頭尾）
    end: int = 0
    aspect: str = "16:9"                   # 16:9 / 9:16（直式）/ orig（原始比例）
    crop: float = .5                       # 16:9 的上下裁切位置，0 = 最上、1 = 最下
    cropx: float = .5                      # 直式的左右裁切位置，0 = 最左、1 = 最右
    margin: int = 0                        # 星軌離地景多遠才開始出現（4K px）
    tail: int = 56                         # 尾巴長度：亮度降到 10% 所需張數
    infinite: bool = False                 # True = 不變淡（累積星軌）
    threshold: float = 5.0                 # 星光要比周圍天空亮多少才算
    strength: float = 1.0                  # 尾巴亮度
    intro: int = 0                         # 開頭這麼多張是單純縮時，之後星光才開始累積
    deflicker: str = "off"                 # off / all / left / right
    clean: bool = False                    # 去除飛機與衛星（流星保留）
    planes: object = field(default=None, repr=False, compare=False)   # {張數: [(x0, y0, x1, y1, 半寬), …]}，整張預覽座標
    sky: object = field(default=None, repr=False, compare=False)      # SkyMask：哪裡是天空
    outro: str = "none"                    # none 照常結束 / shrink 收回成星點 / full 累積成完整星軌
    outro_len: int = 0                     # 結尾效果的張數
    hold: int = 0                          # 最後一張定格的張數

    @property
    def decay(self):
        return 1.0 if self.infinite else 10 ** (-1 / max(self.tail, 1))

    def closing(self, i):
        """結尾效果進行到哪裡：0 = 還沒開始，1 = 最後一張。"""
        n = min(self.outro_len, self.end - self.begin)
        return 0.0 if self.outro == "none" or n <= 0 else min(max((i - self.end + n) / n, 0.0), 1.0)

    @property
    def begin(self):
        """彗星效果開始的那一張。"""
        return self.start + min(max(self.intro, 0), self.end - self.start)

    def power(self, i):
        """尾巴亮度。有單純縮時的開頭時，用一秒左右漸變到設定值，效果開始的瞬間星星才不會突然變亮。"""
        if not self.intro or self.strength == 1:
            return self.strength
        return 1 + (self.strength - 1) * min(1.0, (i - self.begin + 1) / 30)

    def warmup(self):
        """從幾張之前開始疊，尾巴才完整（低於 1% 就看不見了）。"""
        return 10 ** 9 if self.infinite else 2 * self.tail


# ---------------------------------------------------------------- 讀照片
def natural(s):
    return [int(t) if t.isdigit() else t.lower() for t in re.split(r"(\d+)", s)]


def list_sequence(folder):
    """回傳 (檔案清單, 略過的檔名)。同資料夾有其他圖片時，只取張數最多的那組編號檔名。"""
    names = [n for n in os.listdir(folder) if n.lower().endswith(EXTS)]
    groups = collections.defaultdict(list)
    for n in names:
        stem, ext = os.path.splitext(n)
        groups[(re.sub(r"\d+", "#", stem), ext.lower())].append(n)
    if not groups:
        return [], []
    best = max(groups.values(), key=len)
    if len(best) < 2:
        best = names
    keep = set(best)
    return ([os.path.join(folder, n) for n in sorted(best, key=natural)],
            sorted(n for n in names if n not in keep))


def open_rgb(path, min_w=None):
    """開啟成 8-bit RGB。min_w 有給時，JPEG 直接以縮小倍率解碼（快很多）。"""
    try:
        return _open_rgb(path, min_w)
    except OSError:
        raise OSError(f"無法讀取 {os.path.basename(path)}，檔案可能損壞或不完整。") from None


def _open_rgb(path, min_w):
    if path.lower().endswith((".tif", ".tiff")):
        a = cv2.imdecode(np.fromfile(path, np.uint8), cv2.IMREAD_COLOR)
        if a is None:
            raise OSError
        return Image.fromarray(cv2.cvtColor(a, cv2.COLOR_BGR2RGB))
    im = Image.open(path)
    if min_w and im.format == "JPEG":
        turned = im.getexif().get(274, 1) in (5, 6, 7, 8)
        im.draft("RGB", (1, min_w) if turned else (min_w, 1))
    im = ImageOps.exif_transpose(im)
    im.load()
    return im if im.mode == "RGB" else im.convert("RGB")


def image_size(path):
    if path.lower().endswith((".tif", ".tiff")):
        return open_rgb(path).size
    try:
        im = Image.open(path)
    except OSError:
        raise OSError(f"無法讀取 {os.path.basename(path)}，檔案可能損壞或不完整。") from None
    w, h = im.size
    return (h, w) if im.getexif().get(274, 1) in (5, 6, 7, 8) else (w, h)


class Geometry:
    """輸出畫面 = gw × gh 的格網 × 倍率 s，並記得它在整張照片（1920 px 寬的快取）上的位置。"""
    def __init__(self, src, aspect="16:9", crop=.5, cropx=.5):
        self.src = W, H = src
        full, FW = max(2, round(480 * H / W)), 480 * PREVIEW
        k = W / FW                                                    # 快取 1 px = 原始幾 px
        if aspect == "9:16":
            self.gw, self.gh = 270, 480
            bw, bh = min(W, H * 9 / 16), min(H, W * 16 / 9)
            x0, y0 = cropx * (W - bw), crop * (H - bh)
            even = lambda v: int(v / k / 2 + .5) * 2                  # 偶數，縮小一半解碼時才對得齊
            self.cw, self.ch = even(bw), even(bh)
            self.cx, self.cy = min(even(x0), FW - self.cw), min(even(y0), max(full * PREVIEW - self.ch, 0))
        else:                                                         # 寬度用滿，只裁上下
            self.gw, self.gh = 480, min(270, full) if aspect == "16:9" else full
            bw, bh = W, min(H, W * self.gh / 480)
            x0, y0 = 0, crop * (H - bh)
            self.cx, self.cy, self.cw, self.ch = 0, int(y0 / k / 2 + .5) * 2, FW, self.gh * PREVIEW
        self.box = (x0, y0, x0 + bw, y0 + bh)
        self.z = self.gw * PREVIEW / self.cw                          # 快取 1 px = 預覽幾 px
        self.native = (self.cw, self.ch) == (self.gw * PREVIEW, self.gh * PREVIEW)

    def size(self, s):
        return self.gw * s, self.gh * s

    def cut(self, a, q=1):
        """從整張照片大小（除以 q）的影像或遮罩，切出這個畫面。"""
        at = lambda v: int(v / q + .5)
        r = fit(a[at(self.cy):], at(self.ch))[:, at(self.cx):at(self.cx) + at(self.cw)]
        if self.native:
            return np.ascontiguousarray(r)
        w, h = self.gw * PREVIEW // q, self.gh * PREVIEW // q
        return cv2.resize(r, (w, h), interpolation=cv2.INTER_LINEAR if w >= r.shape[1] else cv2.INTER_AREA)

    def load(self, path, s):
        w, h = self.size(s)
        x0, y0, x1, y1 = self.box
        need = None if s >= 8 else math.ceil(w * self.src[0] / (x1 - x0))
        im = open_rgb(path, need)
        k = im.size[0] / self.src[0]
        box = (x0 * k, y0 * k, min(x1 * k, im.size[0]), min(y1 * k, im.size[1]))
        return np.array(im.resize((w, h), Image.LANCZOS, box=box))


def fit(a, h):
    """補／切到剛好 h 列（縮放取整可能差一兩列）。"""
    return a[:h] if len(a) >= h else np.concatenate([a, np.repeat(a[-1:], h - len(a), 0)])


# ---------------------------------------------------------------- 共用小工具
def ordered(pool_n, fn, items, cancel=None, ahead=None):
    """多執行緒處理、依序吐出結果，且同時在記憶體中的張數有上限。"""
    ahead = ahead or pool_n
    ex = ThreadPoolExecutor(pool_n)
    q, it, more = collections.deque(), iter(items), True
    try:
        while more or q:
            while more and len(q) < ahead:
                try:
                    k = next(it)
                except StopIteration:
                    more = False
                    break
                q.append((k, ex.submit(fn, k)))
            if not q:
                break
            if cancel is not None and cancel.is_set():
                raise Cancelled
            k, f = q.popleft()
            yield k, f.result()
    finally:
        ex.shutdown(wait=True, cancel_futures=True)


def blur(a, sigma):
    r = int(4 * sigma + .5)
    return cv2.GaussianBlur(a, (2 * r + 1, 2 * r + 1), sigma, borderType=cv2.BORDER_REFLECT)


def gauss1d_time(a, sigma):
    r = int(4 * sigma + .5)
    k = np.exp(-.5 * (np.arange(-r, r + 1) / sigma) ** 2)
    k /= k.sum()
    p = np.concatenate([np.repeat(a[:1], r, 0), a, np.repeat(a[-1:], r, 0)])
    out = np.zeros_like(a)
    for i, w in enumerate(k):
        out += w * p[i:i + len(a)]
    return out


def median_time(a, n):
    r = n // 2
    p = np.concatenate([np.repeat(a[:1], r, 0), a, np.repeat(a[-1:], r, 0)])
    with ThreadPoolExecutor(8) as ex:
        return np.stack(list(ex.map(lambda i: np.partition(p[i:i + n], r, axis=0)[r], range(len(a)))))


# ---------------------------------------------------------------- 一組照片
class Sequence:
    """照片清單＋開啟時的快速分析（預覽快取、中位數影像、低解析亮度）。"""
    def __init__(self, folder):
        self.folder = folder
        self.files, self.skipped = list_sequence(folder)
        if len(self.files) < 2:
            raise ValueError("這個資料夾裡沒有連號的 JPG、TIFF 或 PNG 照片。")
        self.src = image_size(self.files[0])
        self.disk = Cache(folder, self.files)
        self.reread = len(self.files)                # 這次開啟真正重讀的張數（其餘來自快取）
        self._gain = {}

    def geometry(self, p):
        return Geometry(self.src, p.aspect, p.crop, p.cropx)

    def __len__(self):
        return len(self.files)

    def analyze(self, progress=None, cancel=None, workers=8):
        n = len(self.files)
        have = self.disk.load(self.src)
        todo = [i for i in range(n) if i not in have]
        self.reread = len(todo)
        geo = Geometry(self.src, "orig")             # 快取整張畫面，之後調裁切不必重讀
        cache, low = [None] * n, np.zeros((n, geo.gh // 2, geo.gw // 2, 3), np.uint8)

        def job(i):
            if image_size_fast(self.files[i]) not in (None, self.src):
                raise ValueError(f"{os.path.basename(self.files[i])} 的尺寸和第一張不同。")
            a = geo.load(self.files[i], PREVIEW)
            ok, buf = cv2.imencode(".jpg", a, [cv2.IMWRITE_JPEG_QUALITY, 93, cv2.IMWRITE_JPEG_SAMPLING_FACTOR,
                                                cv2.IMWRITE_JPEG_SAMPLING_FACTOR_444])   # 編解碼通道順序一致即可
            l = cv2.medianBlur(cv2.resize(a, (geo.gw, geo.gh), interpolation=cv2.INTER_AREA), 7)
            l = cv2.resize(l, (geo.gw // 2, geo.gh // 2), interpolation=cv2.INTER_AREA)
            return buf, l

        for i, (buf, l) in have.items():
            cache[i], low[i] = buf, l
        for k, (i, (buf, l)) in enumerate(ordered(workers, job, todo, cancel, workers * 2)):
            cache[i], low[i] = buf, l
            if progress:
                progress(k + 1, len(todo))
        self.cache, self.low = cache, low
        self.full = geo
        if todo:
            self.disk.save(self.src, cache, low)

    def preview(self, i, g, half=False, gray=False):
        q = 2 if half else 1
        mode = {(0, 0): cv2.IMREAD_COLOR, (1, 0): cv2.IMREAD_REDUCED_COLOR_2, (0, 1): cv2.IMREAD_GRAYSCALE,
                (1, 1): cv2.IMREAD_REDUCED_GRAYSCALE_2}[int(half), int(gray)]
        a = cv2.imdecode(self.cache[i], mode)
        return g.cut(a, q)

    # ---- 換了構圖就分成不同場景；只是光線改變（車燈、天亮）不算
    def split_scenes(self, cancel=None, least=5):
        """回傳 [(first, last), …]。少於 least 張的片段（調整相機時拍的）略過。"""
        n = len(self)
        old = self.disk.get("scenes")
        if old is not None:
            return [tuple(int(v) for v in r) for r in old["scenes"]]

        def rough(i):
            y = cv2.GaussianBlur(np.log(self.low[i].astype(np.float32) @ LUM + 6), (0, 0), 1.2)
            e = cv2.magnitude(cv2.Sobel(y, cv2.CV_32F, 1, 0), cv2.Sobel(y, cv2.CV_32F, 0, 1))
            e = cv2.resize(cv2.GaussianBlur(np.minimum(e, .8), (0, 0), 1.5), (120, 80), interpolation=cv2.INTER_AREA)
            e -= e.mean()
            return e / (np.linalg.norm(e) + 1e-6)

        F = [r for _, r in ordered(8, rough, range(n), cancel)]

        def outline(i):
            """輪廓位置（和亮度無關）的頻譜，用來比對兩張是不是同一個構圖。"""
            y = cv2.medianBlur(self.preview(i, self.full, half=True, gray=True), 5).astype(np.float32)
            y = cv2.GaussianBlur(np.log(y + 6), (0, 0), 1)
            e = cv2.magnitude(cv2.Sobel(y, cv2.CV_32F, 1, 0), cv2.Sobel(y, cv2.CV_32F, 0, 1))
            e = e / (cv2.blur(e, (61, 61)) + .03)
            return np.clip(e - cv2.blur(e, (61, 61)), 0, 3)

        def same(i, j):
            a, b = outline(i), outline(j)
            f = np.fft.irfft2(np.fft.rfft2(a) * np.conj(np.fft.rfft2(b)), a.shape)
            here = max(f[y, x] for y in (-1, 0, 1) for x in (-1, 0, 1))
            m = np.median(f)
            if (here - m) / (f.std() + 1e-9) > 12:
                return True
            k = 24                                   # 只偏了幾十 px：同一場景，交給位移偵測處理
            near = np.roll(f, (k, k), (0, 1))[:2 * k + 1, :2 * k + 1].max()
            return (near - m) / (f.std() + 1e-9) > 12

        def check(i):                                # i 和前一張不像：再往後看兩張，免得被單張閃光騙到
            return not any(same(i - 1, j) for j in range(i, min(i + 3, n)))

        cand = [i for i in range(1, n) if float((F[i] * F[i - 1]).sum()) < .93]
        cuts = [i for i, r in ordered(6, check, cand, cancel) if r]
        edges = [0, *cuts, n]
        out = [(a, b - 1) for a, b in zip(edges, edges[1:]) if b - a >= least] or [(0, n - 1)]
        self.disk.put("scenes", scenes=np.array(out))
        return out

    # ---- 這段照片的天空範圍
    def find_sky(self, first, last, progress=None, cancel=None):
        """回傳 (中位數影像, SkyMask, 是否看得到星星)。"""
        key = f"sky|{first}|{last}"
        old = self.disk.get(key)
        if old is not None:
            return old["med"], SkyMask(old["sky"]), bool(old["stars"])

        def check():
            if cancel is not None and cancel.is_set():
                raise Cancelled
        ev = skymask.evidence(lambda i, half, gray: self.preview(i, self.full, half, gray), first, last, check, progress)
        mask, stars = skymask.detect(ev)
        self.disk.put(key, med=ev[0], sky=mask.sky, stars=stars)
        return ev[0], mask, stars

    # ---- 天空去閃：每張一片很平滑的亮度增益，把忽明忽暗的光害拉平
    def gain(self, params, g, cancel=None):
        if params.deflicker == "off":
            return None
        key = (params.deflicker, params.start, params.end, g.cx, g.cy, g.gw, g.gh, params.sky.id)
        hit = self._gain.get(key)
        if hit is not None:
            return hit
        d = cv2.resize(g.cut(params.sky.sdf) * g.z, (g.gw, g.gh), interpolation=cv2.INTER_AREA)
        sky = (d > 6 * PREVIEW).astype(np.float32)   # 只看離地景有點距離的天空，避免被樹影干擾
        if not sky.any():
            sky = (d > 0).astype(np.float32)
        tw, th = len(range(2, g.gw, 4)), len(range(2, g.gh, 4))
        small = lambda a: cv2.resize(a, (tw, th), interpolation=cv2.INTER_AREA)
        near, wide = (lambda a: blur(a, 2.2)), (lambda a: blur(a, 11.25))
        s0 = small(sky)
        sky2 = cv2.resize(sky, (g.gw // 2, g.gh // 2), interpolation=cv2.INTER_AREA)[..., None]
        n1, n2 = near(s0), wide(s0)

        def job(i):
            a = small(g.cut(self.low[i], 8).astype(np.float32) / 255 * sky2)
            L = (near(a) + .02 * wide(a)) / (n1 + .02 * n2 + 1e-9)[..., None]
            return np.log(np.maximum(L, 1e-4))

        c = np.stack([r for _, r in ordered(8, job, range(params.start, params.end + 1), cancel)])
        G = np.exp(gauss1d_time(median_time(c, 9), 5) - c)
        if params.deflicker != "all":
            u = (np.arange(g.gw)[2::4]) / g.gw
            if params.deflicker == "right":
                u = 1 - u
            u = np.clip((u - .5) / .18, 0, 1)
            G = 1 + (G - 1) * (1 - u * u * (3 - 2 * u))[None, None, :, None]
        G = G.astype(np.float32)
        self._gain = {key: G}
        return G

    # ---- 飛機和衛星在每一張裡經過的線段（流星不在內）
    def find_planes(self, first, last, mask, progress=None, cancel=None):
        key, tag = f"planes|{first}|{last}", mask.tag()
        old = self.disk.get(key)
        if old is not None and str(old["mask"]) == tag:
            out = {}
            for i, *v in old["rows"].tolist():
                out.setdefault(int(i), []).append(tuple(v))
            return out
        with ThreadPoolExecutor(8) as ex:
            def run(fn, items):
                out = []
                for r in ex.map(fn, items):
                    if cancel is not None and cancel.is_set():
                        ex.shutdown(wait=True, cancel_futures=True)
                        raise Cancelled
                    out.append(r)
                return out
            found = movers.find(lambda i: self.preview(i, self.full, gray=True), first, last, mask.sky, run, progress)[0]
        out = {i: [tuple(float(x) for x in v) for v in found[i]] for i in sorted(found)}
        rows = [(i, *v) for i, L in out.items() for v in L]
        self.disk.put(key, mask=tag, rows=np.array(rows, np.float64).reshape(-1, 6))
        return out

    # ---- 相機位移：地景邊緣相對於整段中位數位置的偏移（4K px）
    def camera_shift(self, first, last, median, mask, cancel=None):
        g = self.full
        W, H = g.size(2)
        d = cv2.resize(fit(mask.sdf, H * 2), (W, H), interpolation=cv2.INTER_AREA) / 2
        m = np.clip(1 - d / 6, 0, 1).astype(np.float32)               # 地景加上一點點邊緣
        rows = np.flatnonzero(m.max(axis=1) > 0)
        top = int(rows[0]) if len(rows) else 0
        m = m[top:] * cv2.createHanningWindow((W, H), cv2.CV_32F)[H // 2:H // 2 + 1] ** .25

        def feat(a):
            v = blur(a[top:].astype(np.float32), .8)
            v = np.log(v + 6)
            return cv2.magnitude(cv2.Sobel(v, cv2.CV_32F, 1, 0), cv2.Sobel(v, cv2.CV_32F, 0, 1)) * m

        ref = feat(cv2.resize(cv2.transform(fit(median, g.gh * PREVIEW), np.float32([[.114, .587, .299]])), (W, H),
                              interpolation=cv2.INTER_AREA))

        def job(i):
            (dx, dy), r = cv2.phaseCorrelate(ref, feat(self.preview(i, g, half=True, gray=True)))
            return dx * 4, dy * 4, r

        return np.array([r for _, r in ordered(8, job, range(first, last + 1), cancel)])

    def stable_range(self, first, last, median, mask, cancel=None):
        """開頭或結尾若相機還在移動，回傳建議的 (start, end)，以及中段位移的張數。"""
        if (~mask.sky).mean() < .02 or last - first < 5:              # 沒有地景可以比對
            return first, last, 0
        key, tag = f"stable|{first}|{last}", mask.tag()
        old = self.disk.get(key)
        if old is not None and str(old["mask"]) == tag:
            return tuple(int(v) for v in old["range"])
        sh = self.camera_shift(first, last, median, mask, cancel)[:, :2]
        bad = np.hypot(*(sh - np.median(sh, 0)).T) > 4
        n = len(bad)
        lead, tail = np.flatnonzero(bad[:n // 3]), np.flatnonzero(bad[n - n // 3:])
        # 只有「從頭（或到尾）幾乎連續」的位移才建議裁掉
        a = int(lead[-1]) + 1 if len(lead) and bad[:lead[-1] + 1].mean() > .6 else 0
        b = n - n // 3 + int(tail[0]) - 1 if len(tail) and bad[n - n // 3 + tail[0]:].mean() > .6 else n - 1
        out = first + a, first + b, int(bad[a:b + 1].sum())
        self.disk.put(key, mask=tag, range=np.array(out))
        return out


def image_size_fast(path):
    return None if path.lower().endswith((".tif", ".tiff")) else image_size(path)


# ---------------------------------------------------------------- 彗星尾巴
def blend(f, b, t):
    """把星軌 t 疊回當張照片 f。沒有星軌的地方權重是 0，保留當張原本的畫面。"""
    r, g, u = cv2.split(t)
    w = cv2.max(cv2.max(r, g), u)
    w -= 2
    w /= 8
    np.clip(w, 0, 1, out=w)
    F = f.astype(np.float32)
    v = cv2.add(b, t)
    np.minimum(v, 255, out=v)
    v -= F
    np.maximum(v, 0, out=v)
    # 前景晃進天空時（樹葉、人、鳥）會比背景暗一截：那裡被擋住了，不畫星軌。先平均 5×5 才不受雜訊影響
    dark = cv2.boxFilter(cv2.transform(b - F, LUM.reshape(1, 3)), -1, (5, 5))
    base = cv2.transform(b, LUM.reshape(1, 3))
    w *= np.clip(1 - (dark - .18 * base - 5) / (.12 * base + 4), 0, 1)
    v *= cv2.merge([w, w, w])
    v += F
    v += .5
    return v.astype(np.uint8)


class Comet:
    """在指定倍率 s 下的天空遮罩、背景估計與星光累積。"""
    old = None                                       # 上一張處理好的畫面，用來補飛機經過的地方

    def lane(self, i, W=None, H=None):
        """第 i 張裡飛機經過的範圍（只在天空內）。沒有就回傳 None。"""
        L = self.p.planes.get(i) if self.p.clean and self.p.planes else None
        if not L:
            return None
        W, H = W or self.W, H or self.H
        g = self.g
        k = W / g.cw
        m = np.zeros((H, W), np.uint8)
        for x0, y0, x1, y1, w in sorted(L, key=lambda v: v[4] < 0):      # 半寬是負的：穿過飛機線的流星，最後再挖空
            a, b = ((int(round((x - g.cx) * k * 8)), int(round((y - g.cy) * k * 8))) for x, y in ((x0, y0), (x1, y1)))
            cv2.line(m, a, b, 255 if w > 0 else 0, max(1, int(round(2 * abs(w) * k))), cv2.LINE_AA, 3)
        yb = self.YB * H // self.H
        m[yb:] = 0
        M = self.M if H == self.H else cv2.resize(self.M, (W, yb), interpolation=cv2.INTER_AREA)
        m[:yb] = np.minimum(m[:yb], (M * 255).astype(np.uint8))
        return m if m.any() else None

    @staticmethod
    def patch(f, old, m, b, bo):
        """飛機經過的地方換成上一張照片同一位置的實拍像素，亮度依兩張的天空底色對齊。"""
        y = np.flatnonzero(m.any(axis=1))
        s = slice(int(y[0]), int(y[-1]) + 1)
        a = m[s].astype(np.float32)[..., None] / 255
        src = old[s].astype(np.float32) + (b[s] - bo[s] if bo is not None else 0)
        f[s] = np.clip(f[s] + a * (src - f[s]) + .5, 0, 255).astype(np.uint8)

    def __init__(self, seq, params, s, cancel=None):
        self.seq, self.p, self.s = seq, params, s
        g = self.g = seq.geometry(params)
        self.W, self.H = g.size(s)
        self.G = seq.gain(params, g, cancel)
        d = g.cut(params.sky.sdf) * g.z
        # 去閃的增益在地景上逐漸減到 1：緊鄰天空的部分跟著調，才不會有接縫；再遠就完全不動
        far = np.clip(1 + cv2.resize(d, (g.gw, g.gh), interpolation=cv2.INTER_AREA) / 160, 0, 1).astype(np.float32)
        self.soft = (far * far * (3 - 2 * far))[..., None]
        if s != PREVIEW:
            d = cv2.resize(d, (self.W, self.H), interpolation=cv2.INTER_LINEAR) * (s / PREVIEW)
        M = np.clip((d - params.margin * s / 8) / (6 * s / 8), 0, 1).astype(np.float32)
        rows = np.flatnonzero(M.max(axis=1) > 0)
        if not len(rows):
            raise ValueError("天空範圍是空的，請用「加入天空」塗出天空。")
        m8 = (M.reshape(g.gh, s, g.gw, s).min(axis=(1, 3)) >= 1).astype(np.float32)
        self.YB = int(np.clip(math.ceil((rows[-1] + 1) / s) * s, s, self.H))
        self.M = M[:self.YB]
        self.m8, self.n8 = m8, np.maximum(blur(m8, 3.0), .02)
        bad = (blur(m8, 3.0) < .02).astype(np.uint8)
        if bad.all():
            raise ValueError("天空範圍太小，請用「加入天空」多塗一點。")
        _, lab = cv2.distanceTransformWithLabels(bad, cv2.DIST_L2, 5, labelType=cv2.DIST_LABEL_PIXEL)
        good = np.flatnonzero(bad.ravel() == 0)
        lut = np.zeros(lab.max() + 1, np.int64)
        lut[lab.ravel()[good]] = good
        self.far = lut[lab]
        self.thr = params.threshold
        n = 16 if s >= 8 else 4
        step = math.ceil(self.YB / n)
        self.bands = [slice(i, min(i + step, self.YB)) for i in range(0, self.YB, step)]
        self.E = np.zeros((self.YB, self.W, 3), np.float32)
        self.last()

    def last(self):
        """結尾效果需要的紀錄：A = 目前的星光是哪一張留下的；F = 到目前為止最亮的星光（累積成完整星軌才用）。"""
        p, n = self.p, self.YB * self.W
        self.A = np.zeros(n, np.uint16) if p.outro != "none" and p.outro_len > 0 else None
        self.F = np.zeros((n, 3), np.uint8) if self.A is not None and p.outro == "full" and not p.infinite else None

    def reset(self):
        self.E[:] = 0
        self.old = None
        self.last()

    def note(self, i, idx, v, e):
        """記下第 i 張帶來的星光；e 是變淡後、還沒加上這張的舊星光（同樣的像素）。"""
        if self.A is None or not len(idx):
            return
        t = v.max(axis=1)
        if self.F is None:
            self.A[idx[t >= e.max(axis=1)]] = i - self.p.start
        else:
            new = t > self.F[idx].max(axis=1)
            self.F[idx[new]] = np.minimum(v[new] + .5, 255)
            self.A[idx[new]] = i - self.p.start

    def close(self, i, e, s):
        """結尾：依每個像素的星光「幾張前留下的」決定剩多少，尾巴才會沿著軌跡縮短或伸長。s = 列的範圍。"""
        p, u = self.p, self.p.closing(i)
        if u <= 0 or self.A is None or (p.outro == "full" and self.F is None):
            return e
        age = i - p.start - self.A[s.start * self.W:s.stop * self.W].astype(np.int32)
        ages = np.arange(p.end - p.start + 2, dtype=np.float32)
        if p.outro == "shrink":
            ref = p.tail if not p.infinite else max((p.end - p.begin) / 3, 1)
            rate = min((max(1 - u, 1e-4) ** -1.5 - 1) / ref, 6)
            return e * np.power(10, -ages * rate).astype(np.float32)[age].reshape(e.shape[0], self.W, 1)
        k = np.power(10, -ages * (1 - u) ** 2 / p.tail).astype(np.float32)[age]
        f = self.F[s.start * self.W:s.stop * self.W] * k[:, None]
        return np.maximum(e, f.reshape(e.shape))

    def gain_map(self, i):
        u = cv2.resize(self.G[i - self.p.start], (self.g.gw, self.g.gh), interpolation=cv2.INTER_CUBIC)
        return (1 + (u - 1) * self.soft).astype(np.float32)

    def background(self, f):
        """每格取中位數（星點不影響），再平滑成沒有星星的天空亮度。"""
        g, s = self.g, self.s
        rows = min(g.gh, self.YB // s + 1)
        s = f.shape[1] // g.gw                       # 播放用的半尺寸畫面也適用
        b = np.zeros((g.gh, g.gw, 3), np.float32)
        if s >= 8:                                   # 先縮一半再取中位數，結果幾乎相同但快四倍
            t = s // 2
            a = cv2.resize(f[:rows * s], (self.W // 2, rows * t), interpolation=cv2.INTER_AREA)
            a = a.reshape(rows, t, g.gw, t, 3).transpose(0, 2, 4, 1, 3).reshape(rows, g.gw, 3, t * t)
            k = t * t // 2
            a = np.partition(a, (k - 1, k), axis=-1)
            b[:rows] = (a[..., k - 1].astype(np.float32) + a[..., k]) / 2
        else:                                        # 預覽用更快的近似
            b[:rows] = cv2.medianBlur(cv2.resize(f[:rows * s], (g.gw, rows), interpolation=cv2.INTER_AREA), 5)
        near = np.maximum(cv2.medianBlur(b, 3), cv2.morphologyEx(b, cv2.MORPH_OPEN, np.ones((5, 5), np.uint8)))
        calm = cv2.medianBlur(b, 5)                  # 抹掉星點，只剩雲紋
        b = blur(b * self.m8[..., None], 3.0) / self.n8[..., None]
        b = b.reshape(-1, 3)[self.far].astype(np.float32)
        # 雲紋越明顯，星光門檻越高；晴空的起伏不到 1，不受影響
        t = np.abs(cv2.transform(calm - b, LUM.reshape(1, 3))) * self.m8
        t = np.maximum(cv2.GaussianBlur(t, (0, 0), 3) * 1.6 - 1.2, 0) * 3
        # 偵測星光用的底。開運算會抹掉小亮點（星星、行星）但保留大片亮區的邊緣，雲就不會被當成星星疊出殘影
        return b, np.where(self.m8[..., None] > 0, np.maximum(b, near), b).astype(np.float32), t.astype(np.float32)

    def load(self, i):
        f = self.g.load(self.seq.files[i], self.s)
        if self.G is not None:
            u = self.gain_map(i)
            for y in range(0, self.H, 120):
                z = min(y + 120, self.H)
                f[y:z] = cv2.convertScaleAbs(cv2.multiply(f[y:z], band_resize(u, self.W, self.H, y, z), dtype=cv2.CV_32F))
        lane = self.lane(i)
        if i < self.p.begin and lane is None and not self.next_lane(i):      # 單純縮時的開頭（去閃照做）
            return f, None, None, None
        b, floor, rough = self.background(f)         # 背景只留小格網、星光只留有值的像素，4K 才不會吃光記憶體
        ex = []
        for s in self.bands:
            d = cv2.subtract(f[s], band_resize(floor, self.W, self.H, s.start, s.stop), dtype=cv2.CV_32F)
            np.maximum(d, 0, out=d)
            w = cv2.transform(d, LUM.reshape(1, 3))
            w -= self.thr + band_resize(rough, self.W, self.H, s.start, s.stop)
            w /= 7
            np.clip(w, 0, 1, out=w)
            w *= self.M[s].reshape(w.shape)
            if lane is not None:                     # 飛機的光不累積成尾巴
                w[lane[s] > 40] = 0
            idx = np.flatnonzero(w).astype(np.int32)
            ex.append((idx, d.reshape(-1, 3)[idx] * w.reshape(-1, 1)[idx]))
        return f, b, ex if i >= self.p.begin else None, lane

    def next_lane(self, i):
        return bool(self.p.clean and self.p.planes and self.p.planes.get(i + 1))

    def step(self, i, item, pool, want=True):
        f, b, ex, lane = item
        full = lambda g: cv2.resize(g, (self.W, self.H), interpolation=cv2.INTER_LINEAR)
        if lane is not None:
            B = full(b)
            self.patch(f, *((self.old[0], lane, B, full(self.old[1])) if self.old else (B, lane, B, None)))
        self.old = (f.copy(), b) if self.next_lane(i) else None          # 下一張有飛機才需要留
        if ex is None:
            return f if want else None
        d, k = self.p.decay, self.p.power(i)

        def job(z):
            s, (idx, v) = z
            e = self.E[s]
            if d < 1:
                e *= d
            q = e.reshape(-1, 3)
            was = q[idx]
            self.note(i, idx + s.start * self.W, v, was)
            q[idx] = np.maximum(was, v)
            if want:
                t = self.close(i, e, s)
                t = t if k == 1 else t * k
                f[s] = blend(f[s], band_resize(b, self.W, self.H, s.start, s.stop, cv2.INTER_CUBIC), t)

        list(pool.map(job, zip(self.bands, ex)))
        return f if want else None

    def run(self, first, last, workers, cancel=None, want=lambda i: True):
        with ThreadPoolExecutor(8) as pool:
            for i, item in ordered(workers, self.load, range(first, last + 1), cancel):
                yield i, self.step(i, item, pool, want(i))


class PreviewComet(Comet):
    """1920 px 預覽：只處理有星光的像素，並記住每張的星光，拉滑桿時不必重算。

    縮小後星點的峰值會變暗，所以門檻與亮度乘上實測的校正值，讓預覽接近 4K 成品。"""
    THR, GAIN = .5, 1.28

    def __init__(self, seq, params, cancel=None):
        super().__init__(seq, params, PREVIEW, cancel)
        self.stars, self.held, self.kept = {}, 0, None
        self.pool = ThreadPoolExecutor(8)
        self.E = self.E.reshape(-1, 3)
        self.sky = np.uint8(self.M > 0)

    @staticmethod
    def key(p):
        """這些參數沒變，就能沿用已算好的星光。"""
        return p.sky.id, p.clean and id(p.planes), p.margin, p.threshold, p.deflicker, p.crop, p.cropx, p.aspect, \
            (p.start, p.end) if p.deflicker != "off" else None

    def _grid(self, i, f):
        """背景格網；去閃時一併乘上增益。"""
        return *self.background(f), None if self.G is None else self.gain_map(i)

    def sparse(self, i):
        r = self.stars.get(i)
        if r is not None:
            return r
        f = self.seq.preview(i, self.g)
        _, b, rough, u = self._grid(i, f)
        f = f[:self.YB]
        thr = self.thr * self.THR
        gray = cv2.transform(f, LUM.reshape(1, 3))                      # uint8
        bg = cv2.resize(cv2.transform(b, LUM.reshape(1, 3)), (self.W, self.H), interpolation=cv2.INTER_LINEAR)[:self.YB]
        hit = cv2.compare(gray, cv2.convertScaleAbs(bg, beta=thr - 1), cv2.CMP_GT) & self.sky
        idx = np.flatnonzero(hit).astype(np.int32)
        y, x = np.divmod(idx, self.W)
        mx, my = ((x + .5) / self.s - .5).astype(np.float32), ((y + .5) / self.s - .5).astype(np.float32)
        pick = lambda a: sample(a, mx, my)
        d = np.maximum(f.reshape(-1, 3)[idx] - pick(b), 0)
        if u is not None:
            d *= pick(u)
        w = np.clip((d @ LUM - thr - pick(rough)) / 5, 0, 1) * self.M.reshape(-1)[idx]
        v = np.minimum(d * (w * self.GAIN)[:, None], 255)
        ok = v.max(axis=1) > 2 if len(v) else np.zeros(0, bool)          # 低於 2 的不會顯示
        lane = self.lane(i)
        if lane is not None:
            ok &= lane.reshape(-1)[idx] <= 40
        r = (idx[ok], (v[ok] + .5).astype(np.uint8))
        self.stars[i] = r
        self.held += len(r[0]) * 7
        while self.held > 350e6 and len(self.stars) > 1:                 # 記憶體上限 350 MB，先丟最舊的
            try:
                old = self.stars.pop(next(iter(self.stars)))
            except (KeyError, StopIteration, RuntimeError):
                break
            self.held -= len(old[0]) * 7
        return r

    def play(self, first, last, cancel=None):
        """接在 frame(first-1) 之後，依序吐出 (張數, 半尺寸畫面)。"""
        begin = self.p.begin
        for j, r in ordered(6, lambda j: self.sparse(j) if j >= begin else None, range(first, last + 1), cancel, 16):
            if r is not None:
                self.feed(j, r)
            yield j, self.compose(j, half=True)

    def feed(self, i, r):
        d = self.p.decay
        if d < 1:
            n = len(self.E) // 8 + 1
            list(self.pool.map(lambda k: np.multiply(self.E[k:k + n], d, out=self.E[k:k + n]), range(0, len(self.E), n)))
        idx, v = r
        was = self.E[idx]
        self.note(i, idx, v, was)
        self.E[idx] = np.maximum(was, v)

    def compose(self, i, half=False):
        """把目前的星軌疊到第 i 張。播放時用一半尺寸，畫面才跟得上。"""
        q = 2 if half else 1
        W, H, yb = self.W // q, self.H // q, self.YB // q
        plain = i < self.p.begin
        f = self.seq.preview(i, self.g, half)
        b, _, _, u = self._grid(i, f)
        E = self.E.reshape(self.YB, self.W, 3)
        if self.p.closing(i) > 0 and not plain:
            E = np.concatenate(list(self.pool.map(lambda s: self.close(i, E[s], s), self.bands)))
        if half and not plain:
            E = cv2.resize(E, (W, yb), interpolation=cv2.INTER_AREA)
        k = self.p.power(i)
        n = math.ceil(H / 8)
        lane = self.lane(i, W, H)
        if lane is not None:                         # 飛機本身：用上一張同位置的實拍像素補（上一張也有就用天空底色）
            big = lambda g: cv2.resize(g, (W, H), interpolation=cv2.INTER_LINEAR)
            B, old, before = big(b), None, None
            if i > self.p.start:
                old = self.seq.preview(i - 1, self.g, half)
                before = big(self._grid(i - 1, old)[0])
                other = self.lane(i - 1, W, H)
                if other is not None:
                    old[other > 0] = np.clip(before[other > 0], 0, 255)
            self.patch(f, *((old, lane, B, before) if old is not None else (B, lane, B, None)))

        def job(y):                                  # 每個執行緒處理一條橫帶
            y1 = min(y + n, H)
            up = lambda a: band_resize(a, W, H, y, y1)
            if u is not None:
                f[y:y1] = cv2.convertScaleAbs(cv2.multiply(f[y:y1], up(u), dtype=cv2.CV_32F))
            z = 0 if plain else min(y1, yb)
            if y < z:
                t = E[y:z] * k if k != 1 else E[y:z]
                f[y:z] = blend(f[y:z], band_resize(b if u is None else b * u, W, H, y, z), t)

        list(self.pool.map(job, range(0, H, n)))
        return f

    def frame(self, i, cancel=None, progress=None, deep=False):
        """第 i 張的預覽畫面；結束後 E 停在第 i 張，可以直接接著播放。deep = 從頭開始疊（結尾要完整星軌時）。"""
        self.reset()
        p = self.p
        deep = p.outro == "full" and self.A is not None and (deep or p.closing(i) > 0)
        first = p.begin if deep else max(p.begin, i - p.warmup())
        key = (p.start, p.begin, p.tail, p.infinite)
        if deep and self.kept and self.kept[0] == key and self.kept[1] <= i:
            first = self.kept[1] + 1
            for a, b in zip((self.E, self.A, self.F), self.kept[2]):
                if a is not None:
                    a[:] = b
        for j, r in ordered(8, self.sparse, range(first, i + 1), cancel, 24):
            self.feed(j, r)
            if deep and j == p.end - p.outro_len:
                self.kept = key, j, [None if a is None else a.copy() for a in (self.E, self.A, self.F)]
            if progress:
                progress(j - first + 1, i - first + 1)
        return self.compose(i)


def band_resize(a, W, H, y0, y1, how=cv2.INTER_LINEAR):
    """只放大第 y0–y1 列，結果等同先整張放大再切。倍率一定是整數。"""
    k = H // a.shape[0]
    r0, r1 = y0 // k - 2, (y1 + k - 1) // k + 2
    part = a[np.clip(np.arange(r0, r1), 0, len(a) - 1)]
    return cv2.resize(part, (W, (r1 - r0) * k), interpolation=how)[y0 - r0 * k:y1 - r0 * k]


def sample(a, mx, my):
    """在格網 a 上取任意位置的內插值（cv2.remap 單邊上限 32767，所以排成多列）。"""
    n = len(mx)
    w = 4096
    m = math.ceil(n / w) * w
    if n == 0:
        return np.zeros((0, 3) if a.ndim == 3 else 0, np.float32)
    X = np.zeros(m, np.float32); Y = np.zeros(m, np.float32)
    X[:n], Y[:n] = mx, my
    r = cv2.remap(a, X.reshape(-1, w), Y.reshape(-1, w), cv2.INTER_LINEAR, borderMode=cv2.BORDER_REPLICATE)
    return (r.reshape(-1, 3) if a.ndim == 3 else r.ravel())[:n]


def still(seq, params, i, s=None, cancel=None, workers=4, progress=None):
    """第 i 張加上彗星尾巴的完成畫面。"""
    c = Comet(seq, params, s or work_scale(seq, params), cancel)
    deep = params.outro == "full" and params.closing(i) > 0
    first = min(params.begin if deep else max(params.begin, i - params.warmup()), i)
    out = None
    for j, o in c.run(first, i, workers, cancel, lambda j: j == i):
        out = o
        if progress:
            progress(j - first + 1, i - first + 1)
    return out


# ---------------------------------------------------------------- 影片輸出
def app_dir():
    return os.path.dirname(os.path.abspath(sys.executable if getattr(sys, "frozen", False) else __file__))


def find_ffmpeg():
    import shutil
    for p in (os.path.join(app_dir(), "ffmpeg.exe"), shutil.which("ffmpeg"),
              r"C:\Program Files\LRTimelapse 7\ffmpeg.exe"):
        if p and os.path.isfile(p):
            return p
    return None


def has_nvenc(ff):
    try:
        r = subprocess.run([ff, "-v", "error", "-f", "lavfi", "-i", "color=s=640x360:d=0.1", "-c:v", "h264_nvenc",
                            "-f", "null", "-"], capture_output=True, timeout=20, creationflags=NOWIN)
        return r.returncode == 0
    except Exception:
        return False


FPS = {"23.976": "24000/1001", "24": "24", "25": "25", "29.97": "30000/1001", "30": "30", "50": "50",
       "59.94": "60000/1001", "60": "60"}


def encoder_args(codec, crf, w, h):
    vf = ["-vf", f"scale={w}:{h}:flags=lanczos+accurate_rnd:out_color_matrix=bt709:out_range=tv,format=yuv420p,setsar=1,"
                 "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv"]
    if codec == "h264_nvenc":
        v = ["-c:v", "h264_nvenc", "-preset", "p6", "-tune", "hq", "-rc", "vbr", "-cq", str(crf + 3), "-b:v", "0",
             "-maxrate", "240M", "-bufsize", "480M", "-profile:v", "high", "-spatial-aq", "1"]
    elif codec == "libx265":
        v = ["-c:v", "libx265", "-preset", "medium", "-crf", str(crf + 2), "-tag:v", "hvc1", "-x265-params",
             "log-level=error:pools=6:frame-threads=2:rc-lookahead=15:colorprim=bt709:transfer=bt709:colormatrix=bt709"]
    else:
        v = ["-c:v", "libx264", "-preset", "medium", "-crf", str(crf), "-maxrate", "160M", "-bufsize", "320M",
             "-profile:v", "high", "-threads", "6", "-x264-params", "rc-lookahead=15:colorprim=bt709:transfer=bt709:colormatrix=bt709"]
    return vf + v + ["-movflags", "+faststart"]


def work_scale(seq, params):
    """處理倍率：8 = 4K、4 = 1080p。照片本身不夠大就用 1080p 處理。"""
    if params.aspect == "9:16":
        x0, y0, x1, y1 = seq.geometry(params).box
        return 8 if y1 - y0 >= 2000 else 4
    return 8 if seq.src[0] >= 3000 else 4


def out_size(seq, params, size):
    """輸出尺寸（寬, 高）。size = 寬度；直式時是高度。"""
    if params.aspect == "9:16":
        return round(size * 9 / 32) * 2, size
    g = seq.geometry(params)
    return size, round(g.gh * size / g.gw / 2) * 2


def export_video(seq, params, size, out, fps="29.97", codec="libx264", crf=16, progress=None, cancel=None, workers=4):
    """輸出整段影片。一律以 4K 處理再縮放；先寫暫存檔，完成才換成正式檔名，取消不會留下壞檔。"""
    s = work_scale(seq, params)
    ff = find_ffmpeg()
    if not ff:
        raise RuntimeError("找不到 ffmpeg.exe，請把它放在程式旁邊。")
    c = Comet(seq, params, s, cancel)
    tmp = os.path.splitext(out)[0] + "（輸出中）.mp4"
    cmd = [ff, "-hide_banner", "-loglevel", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{c.W}x{c.H}",
           "-framerate", FPS[fps], "-i", "-", *encoder_args(codec, crf, *out_size(seq, params, size)), tmp]
    p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stderr=subprocess.PIPE, creationflags=NOWIN | 0x4000)
    full_speed(int(p._handle))
    err = []
    t = threading.Thread(target=lambda: err.append(p.stderr.read()), daemon=True)
    t.start()
    n = params.end - params.start + 1
    done = False
    try:
        t0 = time.time()
        for i, o in c.run(params.start, params.end, workers, cancel):
            p.stdin.write(o)
            if i == params.end:                      # 最後定格
                for _ in range(params.hold):
                    if cancel is not None and cancel.is_set():
                        raise Cancelled
                    p.stdin.write(o)
            k = i - params.start + 1
            if progress:
                progress(k, n, (time.time() - t0) / k * (n - k))
        p.stdin.close()
        while p.poll() is None:
            if cancel is not None and cancel.is_set():
                raise Cancelled
            time.sleep(.1)
        t.join(5)
        if p.returncode:
            raise RuntimeError("ffmpeg 失敗：" + (err[0].decode("utf-8", "replace")[-600:] if err else ""))
        os.replace(tmp, out)
        done = True
    except OSError as e:
        t.join(2)
        msg = err[0].decode("utf-8", "replace")[-600:] if err else ""
        raise RuntimeError(f"影片寫入失敗：{msg or e}")
    finally:
        if not done:
            if p.poll() is None:
                p.kill()
                p.wait()
            if os.path.exists(tmp):
                os.remove(tmp)
    return out
