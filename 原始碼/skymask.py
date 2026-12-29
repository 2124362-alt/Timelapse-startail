"""把天空和地景分開。

只靠縮時照片本身的線索，不用 AI 模型：
  1. 星星會移動 —— 很多張裡出現過「不在原位的亮點」的地方就是天空。
  2. 地景不會動 —— 每張都在同一位置、同一方向的邊緣，才算山稜、樹、建築、電線的輪廓；雲和星星會互相抵消。
  3. 從有星星的地方往外擴，碰到靜止的邊緣就停，再依局部的天空顏色修到像素級的輪廓。
"""
import hashlib, itertools
from concurrent.futures import ThreadPoolExecutor

import cv2
import numpy as np

LUM = np.array([.2126, .7152, .0722], np.float32)
_ids = itertools.count(1)


def disk(r):
    return cv2.getStructuringElement(cv2.MORPH_ELLIPSE, (2 * r + 1, 2 * r + 1))


def drop_small(m, least):
    n, l, st, _ = cv2.connectedComponentsWithStats(np.uint8(m), connectivity=8)
    k = st[:, 4] >= least
    k[0] = False
    return k[l]


def reach(free, seed):
    """free 之中，和 seed 相連的部分。"""
    n, l = cv2.connectedComponents(np.uint8(free), connectivity=4)
    ok = np.zeros(n, bool)
    ok[np.unique(l[seed & free])] = True
    ok[0] = False
    return ok[l]


class SkyMask:
    """1920 px 寬、整張照片高的天空遮罩（True = 天空）。內容不可變；編輯時產生新的物件。"""
    def __init__(self, sky, edited=False):
        self.sky = np.asarray(sky, bool)
        self.edited, self.id = edited, next(_ids)
        # 離邊界的距離（天空為正）。放大到 4K 時內插距離而不是內插黑白，輪廓才平滑
        a, b = np.uint8(self.sky), np.uint8(~self.sky)
        d = cv2.distanceTransform(a, cv2.DIST_L2, 5) if a.any() else np.zeros(a.shape, np.float32)
        e = cv2.distanceTransform(b, cv2.DIST_L2, 5) if b.any() else np.zeros(a.shape, np.float32)
        if not b.any():
            d[:] = 1e4
        if not a.any():
            e[:] = 1e4
        self.sdf = np.where(self.sky, d - .5, .5 - e).astype(np.float32)

    def tag(self):
        """內容相同就相同的代號，核對快取用。"""
        return hashlib.md5(np.packbits(self.sky).tobytes()).hexdigest()


# ---------------------------------------------------------------- 線索
def evidence(decode, first, last, check=None, progress=None):
    """decode(i, half, gray) → 影像。回傳中位數影像、移動星點密度、靜止邊緣強度與一致性。"""
    n = last - first + 1
    pick = lambda k: np.unique(np.linspace(first, last, min(k, n)).round().astype(int))
    stars, still, med = pick(72), pick(36), pick(21)
    total, count = len(stars) + len(still) + len(med), itertools.count(1)

    def run(fn, items):
        out = []
        for r in ex.map(fn, items):
            if check:
                check()                      # 使用者按取消時會丟出例外
            k = next(count)
            if progress:
                progress(k, total)
            out.append(r)
        return out

    with ThreadPoolExecutor(8) as ex:
        m = np.stack(run(lambda i: decode(i, False, False), med))
        m = np.partition(m, len(m) // 2, axis=0)[len(m) // 2]
        W = LUM.reshape(1, 3)
        gm = cv2.transform(m, W)
        fixed = np.maximum(gm.astype(np.int16) - cv2.medianBlur(gm, 7), 0).astype(np.float32)      # 不動的亮點：路燈、熱點
        fixed = cv2.dilate(fixed, np.ones((3, 3), np.uint8))
        size = (m.shape[1] // 4, m.shape[0] // 4)

        def star(i):
            g = cv2.transform(decode(i, False, False), W)
            h = g.astype(np.float32) - cv2.medianBlur(g, 7)
            t = np.maximum(5 * cv2.blur(np.abs(h), (41, 41)), 5) + fixed
            return cv2.resize((h > t).astype(np.float32), size, interpolation=cv2.INTER_AREA) * 16

        dens = sum(run(star, stars)) / len(stars)

        def grad(i):
            y = cv2.medianBlur(decode(i, True, True), 3).astype(np.float32)
            y = cv2.GaussianBlur(np.log(y + 6), (0, 0), .8)
            return cv2.Sobel(y, cv2.CV_32F, 1, 0, scale=1 / 8), cv2.Sobel(y, cv2.CV_32F, 0, 1, scale=1 / 8)

        R = run(grad, still)
    gx, gy = np.stack([r[0] for r in R]), np.stack([r[1] for r in R])
    del R
    mag = np.hypot(gx, gy).mean(0)
    k = len(gx) // 2
    s = np.hypot(np.partition(gx, k, axis=0)[k], np.partition(gy, k, axis=0)[k])
    co = np.hypot(gx.mean(0), gy.mean(0)) / (mag + 1e-4)
    return m, dens, s, co, n


# ---------------------------------------------------------------- 分割
def _flood(E, a, b):
    """兩種種子同時往外長，在兩者之間最強的邊緣會合。"""
    lab = np.zeros(E.shape, np.uint8)
    lab[b], lab[a] = 2, 1
    k = np.ones((3, 3), np.uint8)
    for t in (.001, .002, .003, .0045, .0065, .009, .013, .02, .03, .05, .08, .15, 9):
        free = E <= t
        for _ in range(500):
            e = free & (lab == 0)
            if not e.any():
                break
            x = (cv2.dilate(np.uint8(lab == 1), k) > 0) & e
            y = (cv2.dilate(np.uint8(lab == 2), k) > 0) & e & ~x
            if not (x.any() or y.any()):
                break
            lab[x], lab[y] = 1, 2
    return lab == 1


def _edges_only(s):
    """扣掉光害造成的緩慢漸層，只留真正的邊緣。"""
    return np.maximum(s - cv2.blur(cv2.erode(s, disk(6)), (25, 25)), 0)


def _coarse(med, dens, s, co, n):
    h, w = s.shape
    E = _edges_only(s * np.clip((co - .35) / .3, 0, 1))
    wall = cv2.dilate(np.uint8(E > (.022 if n >= 40 else .04)), disk(1)) > 0
    D = cv2.resize(cv2.GaussianBlur(dens, (0, 0), 1.6), (w, h), interpolation=cv2.INTER_LINEAR)
    # 找最大一片星點區。天空可以在任何位置（拱門、窗框裡也行），但裡面不會有靜止的邊緣；走動的人群則會夾雜很多
    hot = (D > .03) & ~wall
    patch = cv2.morphologyEx(np.uint8(hot), cv2.MORPH_CLOSE, disk(10))
    k, l, st, _ = cv2.connectedComponentsWithStats(patch, connectivity=8)
    has, full = False, 1.0
    if k > 1:
        z = l == 1 + int(st[1:, 4].argmax())
        has = bool(z.mean() >= .02 and wall[z].mean() < .15)
        full = float((hot & z).sum() / z.sum())
    if not has:                                                  # 沒有星星（天亮、陰天）：從畫面上緣的平滑區域開始長
        seed = np.zeros((h, w), bool)
        seed[:max(4, h // 40)] = True
        seed &= ~wall
        return drop_small(reach(~wall, seed), 300), has
    ref = float(np.median(D[z & hot]))
    hi = max(.03, .12 * ref)
    hot = (D > hi) & ~wall
    if full < .85:                                               # 星星稀疏：把零散的星點區連成一片
        hot = (cv2.morphologyEx(np.uint8(hot), cv2.MORPH_CLOSE, disk(10)) > 0) & ~wall
    k, l, st, _ = cv2.connectedComponentsWithStats(np.uint8(hot), connectivity=4)
    if k < 2:
        return np.zeros((h, w), bool), has
    keep, big = np.zeros(k, bool), st[1:, 4].max()
    for i in range(1, k):                                        # 樹縫、拱門裡的天空也算，但要有同等的星星密度
        x, y, ww, hh, area = st[i]
        if area >= .05 * big or (area >= 300 and np.median(D[y:y + hh, x:x + ww][l[y:y + hh, x:x + ww] == i]) > .35 * ref):
            keep[i] = True
    seed = keep[l]
    sky = reach(~wall, seed)
    if n >= 40:                                                  # 拍這麼多張卻從沒出現星星的深處，是從弱邊緣漏進去的地景
        core = cv2.morphologyEx(np.uint8(seed), cv2.MORPH_OPEN, disk(8)) > 0
        dist = cv2.distanceTransform(np.uint8(~core), cv2.DIST_L2, 5)
        k, l, st, _ = cv2.connectedComponentsWithStats(np.uint8(drop_small(sky & (dist > 40) & (D < .5 * hi), 300)), connectivity=8)
        weak = _edges_only(cv2.GaussianBlur(s, (0, 0), 1) * np.clip((co - .2) / .3, 0, 1))
        lum = cv2.resize(med, (w, h), interpolation=cv2.INTER_AREA).astype(np.float32).mean(2)
        deep = np.zeros((h, w), bool)
        for i in range(1, k):
            z = l == i
            if lum[z].mean() < 180 or np.quantile(weak[z], .9) > .006:        # 亮到過曝的光害區本來就看不到星星，不算
                deep |= z
        if deep.any():
            sky &= _flood(weak, core & sky, deep | (cv2.erode(np.uint8(~sky), disk(3)) > 0))
            body = cv2.dilate(cv2.morphologyEx(np.uint8(sky), cv2.MORPH_OPEN, disk(14)), disk(3)) > 0
            tongue = drop_small(sky & ~body & (D < .5 * ref), 60)             # 沿著雲海或山腳鑽進去的薄片
            sky &= ~tongue
    return drop_small(reach(sky, seed), 300), has


def _feature(med):
    """對數亮度＋顏色：暗的山稜和被燈照亮的樹，都和天空有明顯差別。"""
    f = med.astype(np.float32)
    L = np.log(f @ LUM + 5)
    L = (L - np.log(5)) / (np.log(260) - np.log(5)) * 255
    c = (f + 3) / (f.sum(2, keepdims=True) + 9)
    return np.clip(np.dstack([L, (c[..., 0] - 1 / 3) * 330 + 128, (c[..., 2] - 1 / 3) * 330 + 128]), 0, 255).astype(np.float32)


def _refine(med, sky):
    """在邊界附近，和旁邊天空的顏色差超過一半對比的像素就是地景。細樹枝和電線靠這一步。"""
    H, W = med.shape[:2]
    F = _feature(med)
    K = cv2.erode(cv2.resize(np.uint8(sky), (W, H), interpolation=cv2.INTER_NEAREST), disk(1))
    if not K.any():
        return K > 0
    q, kf = 4, K.astype(np.float32)
    a = cv2.resize(F * kf[..., None], (W // q, H // q), interpolation=cv2.INTER_AREA)
    b = cv2.resize(kf, (W // q, H // q), interpolation=cv2.INTER_AREA)
    g = lambda x, sg: cv2.GaussianBlur(x, (0, 0), sg / q)
    mean = (g(a, 8) + .01 * g(a, 40)) / (g(b, 8) + .01 * g(b, 40) + 1e-6)[..., None]
    mean = cv2.resize(mean, (W, H), interpolation=cv2.INTER_LINEAR)
    d = np.abs(cv2.GaussianBlur(F, (0, 0), .7) - mean)
    d = np.maximum(d[..., 0], 1.5 * np.maximum(d[..., 1], d[..., 2]))
    fg = d > np.maximum(.45 * cv2.dilate(d, disk(7)), 7)
    M = (K > 0) | ((cv2.dilate(K, disk(9)) > 0) & ~fg)
    M &= ~((K > 0) & fg & (d > 20) & (cv2.dilate(1 - K, disk(4)) > 0))
    M = reach(M, K > 0)
    n, l, st, _ = cv2.connectedComponentsWithStats(np.uint8(~M), connectivity=8)
    for i in range(1, n):                                        # 北極星、行星：不動的小亮點還是天空
        x, y, ww, hh, area = st[i]
        if max(ww, hh) < 30 and area < 500:
            box = np.s_[y:y + hh, x:x + ww]
            z = l[box] == i
            if (F[box][..., 0] - mean[box][..., 0])[z].mean() > -6:
                M[box][z] = True
    grd = np.uint8(~M)                                           # 前景不會浮在半空中：沒連到畫面邊緣的是雲
    n, l = cv2.connectedComponents(cv2.dilate(grd, disk(9)), connectivity=8)
    ok = np.zeros(n, bool)
    ok[np.unique(np.concatenate([l[0], l[-1], l[:, 0], l[:, -1]]))] = True
    return M | (~ok[l] & (grd > 0))


def detect(ev):
    """自動分離。回傳 (SkyMask, 是否看得到星星)。"""
    med, dens, s, co, n = ev
    sky, has = _coarse(med, dens, s, co, n)
    return SkyMask(_refine(med, sky)), has


# ---------------------------------------------------------------- 筆刷
class Painter:
    """一筆一筆修改遮罩。貼齊邊緣時，只塗到和筆尖下方相近、而且連在一起的像素。"""
    def __init__(self, med):
        self.F = cv2.GaussianBlur(_feature(med), (0, 0), .8)

    def dab(self, sky, x, y, r, value, snap):
        H, W = sky.shape
        r = max(1.0, float(r))
        x0, x1 = max(0, int(x - r)), min(W, int(x + r) + 2)
        y0, y1 = max(0, int(y - r)), min(H, int(y + r) + 2)
        if x0 >= x1 or y0 >= y1:
            return None
        yy, xx = np.mgrid[y0:y1, x0:x1]
        m = (xx - x) ** 2 + (yy - y) ** 2 <= r * r
        if snap and r >= 3:
            f = self.F[y0:y1, x0:x1]
            cx, cy = int(np.clip(x, x0, x1 - 1)) - x0, int(np.clip(y, y0, y1 - 1)) - y0
            tip = np.median(f[max(0, cy - 1):cy + 2, max(0, cx - 1):cx + 2].reshape(-1, 3), axis=0)
            d = np.abs(f - tip)
            d = np.maximum(d[..., 0], 1.5 * np.maximum(d[..., 1], d[..., 2]))
            m &= d < 16
            seed = np.zeros_like(m)
            seed[max(0, cy - 1):cy + 2, max(0, cx - 1):cx + 2] = True
            m = reach(m, seed & m)
            m = cv2.morphologyEx(np.uint8(m), cv2.MORPH_CLOSE, disk(1)) > 0
        sky[y0:y1, x0:x1][m] = value
        return x0, y0, x1, y1
