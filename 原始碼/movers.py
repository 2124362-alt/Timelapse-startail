"""找出飛機和衛星，保留流星。

星星幾乎不動，相鄰兩張互相抵消；剩下的亮線或亮點裡：
  沿著同一方向、以差不多的速度連續出現在好幾張 → 飛機或衛星
  只在一張裡出現 → 流星（或雜訊），完全不碰；流星剛好穿過飛機線時，流星那一段也保留
"""
from collections import defaultdict

import cv2
import numpy as np

K = lambda r: cv2.getStructuringElement(cv2.MORPH_ELLIPSE, (2 * r + 1, 2 * r + 1))
MAX_PER_FRAME = 120
NEAR = 2                                                          # 前後兩張的亮點往外擴幾 px 再抵消（星星每張移動 1–2 px）


def points(gray):
    """只留小亮點和細線，扣掉天空底色與雲。"""
    h, w = gray.shape
    base = cv2.medianBlur(cv2.resize(gray, (w // 4, h // 4), interpolation=cv2.INTER_AREA), 5)
    return cv2.subtract(gray, cv2.resize(base, (w, h), interpolation=cv2.INTER_LINEAR))


def spots(prev, cur, nxt, sky):
    """cur 裡前後兩張都沒有的亮線、亮點。

    回傳 (表格, 像素)。表格每列：中心 x y、方向 dx dy、半長、半寬、亮度；像素：每一塊由哪些座標組成。"""
    near, k = np.zeros_like(cur), np.ones((2 * NEAR + 1, 2 * NEAR + 1), np.uint8)
    for o in (prev, nxt):
        if o is not None:
            near = np.maximum(near, cv2.dilate(o, k))
    d = cv2.subtract(cur, near)
    noise = float(np.std(d[sky][::7])) if sky.any() else 1.0
    m = np.uint8((d > max(6.0, 4.0 * noise)) & sky)
    # 閃燈會讓飛機線斷成一節一節，先把很近的接起來再分組
    n, l = cv2.connectedComponents(cv2.dilate(m, np.ones((9, 9), np.uint8)), connectivity=8)
    if n < 2:
        return np.zeros((0, 7), np.float32), []
    ys, xs = np.nonzero(m)
    lab, w = l[ys, xs], d[ys, xs].astype(np.float64)
    cnt = np.bincount(lab, minlength=n)
    tot = np.bincount(lab, w, n) + 1e-9
    mx, my = np.bincount(lab, w * xs, n) / tot, np.bincount(lab, w * ys, n) / tot
    dx, dy = xs - mx[lab], ys - my[lab]
    sxx, syy, sxy = (np.bincount(lab, w * v, n) / tot for v in (dx * dx, dy * dy, dx * dy))
    a = .5 * np.arctan2(2 * sxy, sxx - syy)
    ux, uy = np.cos(a), np.sin(a)
    along, across = np.abs(dx * ux[lab] + dy * uy[lab]), np.abs(-dx * uy[lab] + dy * ux[lab])
    half, wide = np.zeros(n), np.zeros(n)
    np.maximum.at(half, lab, along)
    np.maximum.at(wide, lab, across)
    ok = cnt >= 4
    ok[0] = False
    i = np.flatnonzero(ok)
    i = i[np.argsort(-(tot[i] * (1 + half[i] / 10)))][:MAX_PER_FRAME]
    order = np.argsort(lab, kind="stable")
    at = np.searchsorted(lab[order], [i, i + 1])
    xy = np.stack([xs, ys], 1).astype(np.int16)[order]
    return (np.stack([mx[i], my[i], ux[i], uy[i], half[i], wide[i], tot[i]], 1).astype(np.float32),
            [xy[a:b] for a, b in zip(*at)])


def _links(A, B, gap):
    """A 的每個亮塊接到 B（隔 gap 張）的可能走法：(a, b, 每張位移)。"""
    if not len(A) or not len(B):
        return []
    D = B[None, :, :2] - A[:, None, :2]
    L = np.hypot(D[..., 0], D[..., 1])
    v = L / gap
    u = D / (L[..., None] + 1e-6)
    ok = (v > 5) & (v < 900)
    for S in (A[:, None], B[None]):
        size = 2 * S[..., 4]                                      # 曝光期間畫出的線長，要和每張前進的距離相稱
        ok &= (v < size / .4 + 6) & (size < 1.35 * v + 10)
        off = np.abs(S[..., 2] * u[..., 1] - S[..., 3] * u[..., 0]) * S[..., 4]      # 線的走向偏離移動方向多少 px
        ok &= off < 2.5 + .05 * S[..., 4]
    a, b = A[:, None, 4], B[None, :, 4]
    ok &= np.maximum(a, b) < 2.2 * np.minimum(a, b) + 5
    return [(int(a), int(b), D[a, b] / gap) for a, b in np.argwhere(ok)]


def tracks(F):
    """F：{張數: spots}。回傳連續移動的軌跡，每條是 [(張數, 編號), …]。"""
    best, ending = {}, defaultdict(list)                         # 狀態 = (張, 塊, 前一張, 前一塊)
    for f in sorted(F):
        for gap in (1, 2):
            p = f - gap
            if p not in F:
                continue
            for a, b, v in _links(F[p], F[f], gap):
                n, back = 2, None
                sp = float(np.hypot(*v))
                for state, pv in ending.get((p, a), ()):           # 接在上一段後面
                    along, across = (v - pv) @ v / sp, abs(pv[0] * v[1] - pv[1] * v[0]) / sp
                    if abs(along) < 4 + .15 * sp and across < 2 + .02 * sp and best[state][0] + 1 > n:
                        n, back = best[state][0] + 1, state
                key = (f, b, p, a)
                best[key] = (n, back)
                ending[(f, b)].append((key, v))
    used, out = set(), []
    for key, (n, _) in sorted(best.items(), key=lambda t: -t[1][0]):
        if n < 2:
            break
        path, k = [], key
        while k is not None:
            path.append((k[0], k[1]))
            last, k = k, best[k][1]
        path.append((last[2], last[3]))
        path.reverse()
        if any(p in used for p in path):
            path = [p for p in path if p not in used]
        S = np.array([F[f][i] for f, i in path]) if path else np.zeros((0, 7))
        need = 3 if len(S) and np.median(S[:, 4]) > 12 else 4 if len(S) and np.median(S[:, 4]) > 7 else 6      # 線越短越像雜訊，要連更多張
        if len(path) == 2 and len(S) == 2 and joined(S, path[1][0] - path[0][0]):
            used.update(path)
            out.append(path)
            continue
        if len(path) < max(need, 3) or not steady(np.array([f for f, _ in path], float), S[:, :2]):
            continue
        path = follow(F, follow(F, path, used, 1), used, -1)
        used.update(path)
        out.append(path)
    return out


def follow(F, path, used, way):
    """確定是飛機之後，沿著航線繼續往後（way=1）或往前（-1）找：變遠變暗時線會變短、變弱，條件放寬。"""
    path = path if way > 0 else path[::-1]
    miss, add = 0, []
    pts = [(f, F[f][i][:2].astype(float)) for f, i in path[-4:]]
    while miss < 3:
        (f0, p0), (f1, p1) = pts[max(0, len(pts) - 4)], pts[-1]
        v = (p1 - p0) / abs(f1 - f0)                              # 每張位移（沿著追的方向）
        sp = float(np.hypot(*v)) + 1e-6
        f = f1 + way * (miss + 1)
        S = F.get(f)
        if S is None:
            break
        hit = None
        if len(S):
            r = S[:, :2] - (p1 + v * (miss + 1))
            along, across = r @ v / sp, np.abs(r[:, 0] * v[1] - r[:, 1] * v[0]) / sp
            lean = np.abs(S[:, 2] * v[1] - S[:, 3] * v[0]) / sp * S[:, 4]
            ok = (np.abs(along) < .4 * sp + 4) & (across < 2.5 + .02 * sp) & (lean < 3 + .05 * S[:, 4]) & (2 * S[:, 4] < 1.4 * sp + 10)
            c = [k for k in np.flatnonzero(ok) if (f, int(k)) not in used]
            if c:
                hit = int(min(c, key=lambda k: across[k] * 3 + abs(along[k])))
        if hit is None:
            miss += 1
            continue
        miss = 0
        add.append((f, hit))
        pts.append((f, S[hit, :2].astype(float)))
    path = path + add
    return path if way > 0 else path[::-1]


def joined(S, gap):
    """只有兩張時：兩條都很長、在同一直線上、而且頭尾相接，才算同一架飛機。"""
    if gap != 1 or S[:, 4].min() < 24:
        return False
    d = S[1, :2] - S[0, :2]
    v = float(np.hypot(*d))
    u = d / v
    off = max(abs(S[k, 2] * u[1] - S[k, 3] * u[0]) * S[k, 4] for k in (0, 1))
    space = v - S[0, 4] - S[1, 4]
    return off < 3 and -.12 * v < space < .3 * v and S[:, 4].max() < 1.35 * S[:, 4].min()


def steady(t, p):
    """整條軌跡是不是等速的平滑曲線（二次曲線擬合）。隨機雜訊湊出來的不會這麼準。"""
    t = (t - t.mean()) / max(np.ptp(t), 1)
    A = np.stack([np.ones_like(t), t, t * t], 1)[:, :3 if len(t) >= 5 else 2]
    r = p - A @ np.linalg.lstsq(A, p, rcond=None)[0]
    d = p[-1] - p[0]
    L = float(np.hypot(*d)) + 1e-6
    step = L / max(len(p) - 1, 1)
    along, across = r @ d / L, (r[:, 0] * d[1] - r[:, 1] * d[0]) / L
    return float(across.std()) < 1.2 + .008 * step and float(along.std()) < 2.5 + .07 * step


def segments(F, T):
    """每條軌跡在每一張佔的線段：{張數: [(x0, y0, x1, y1, 半寬), …]}，往前後各延伸到空檔的一半。"""
    out = defaultdict(list)
    for path in T:
        fr = np.array([f for f, _ in path])
        S = np.array([F[f][i] for f, i in path])
        P = S[:, :2]
        for f in range(int(fr[0]), int(fr[-1]) + 1):               # 中間偵測不到的那張也補上
            x, y = np.interp(f, fr, P[:, 0]), np.interp(f, fr, P[:, 1])
            j = int(np.clip(np.searchsorted(fr, f), 1, len(fr) - 1))
            v = (P[j] - P[j - 1]) / (fr[j] - fr[j - 1])
            sp = float(np.hypot(*v)) + 1e-6
            i = int(np.abs(fr - f).argmin())
            half = max(float(S[i, 4]) + 3, .55 * sp)
            ux, uy = v / sp
            out[f].append((x - ux * half, y - uy * half, x + ux * half, y + uy * half, min(float(np.median(S[:, 5])), 6) + 3.5))
    return dict(out)


def crossing(L, X):
    """這張裡有流星穿過飛機線時，回傳流星的線段。L：飛機線段；X：這張每個亮塊的像素。"""
    out = []
    for xy in X:
        q = xy.astype(np.float64)
        inside, axes = np.zeros(len(q), bool), []
        for x0, y0, x1, y1, w in L:
            d, L2 = np.array([x1 - x0, y1 - y0]), (x1 - x0) ** 2 + (y1 - y0) ** 2 + 1e-9
            t = np.clip((q - (x0, y0)) @ d / L2, 0, 1)
            hit = np.hypot(*(q - (x0, y0) - t[:, None] * d).T) <= w - 2      # 飛機線本身的寬度，不含預留的邊
            if hit.any():
                inside |= hit
                axes.append(d / np.sqrt(L2))
        r = q[~inside]
        if not axes or len(r) < 6:
            continue
        c = r.mean(0)
        u = np.linalg.svd(r - c, full_matrices=False)[2][0]       # 飛機線以外剩下的像素，是不是另一條直線
        along, across = (r - c) @ u, (r - c) @ (-u[1], u[0])
        if np.ptp(along) < 8 or across.std() > 1.6 + .03 * np.ptp(along) or max(abs(u @ a) for a in axes) > .97:
            continue
        a, b = (q - c) @ u, np.abs((q - c) @ (-u[1], u[0]))
        a = a[b < 3.5]
        p0, p1 = c + u * (a.min() - 3), c + u * (a.max() + 3)
        out.append((*p0, *p1, min(np.percentile(np.abs(across), 90), 4) + 1.5))
    return out


def find(gray, first, last, sky, run, progress=None):
    """gray(i) → 1920 px 灰階；sky：天空遮罩；run(fn, items)：平行處理並依序回傳。

    回傳 ({張數: [(x0, y0, x1, y1, 半寬), …]}, 亮塊, 軌跡)。半寬是負的代表穿過飛機線的流星，要保留。"""
    sky = cv2.erode(np.uint8(sky), K(3)) > 0
    F, X, buf = {}, {}, {}
    step = 48                                                     # 分批處理，記憶體只放一批
    for a in range(first, last + 1, step):
        b = min(a + step, last + 1)
        for i, g in run(lambda i: (i, points(gray(i))), range(a + 1 if buf else a, min(b + 1, last + 1))):
            buf[i] = g
        for i, (s, x) in run(lambda i: (i, spots(buf.get(i - 1), buf[i], buf.get(i + 1), sky)), range(a, b)):
            F[i], X[i] = s, x
        for i in [i for i in buf if i < b - 1]:
            del buf[i]
        if progress:
            progress(b - first, last - first + 1)
    T = tracks(F)
    out = segments(F, T)
    for i, L in out.items():
        L += [(*m[:4], -m[4]) for m in crossing(L, X[i])]
    return out, F, T
