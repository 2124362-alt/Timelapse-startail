"""把讀過的照片記下來，重開同一個資料夾不用重讀。

只記縮小的預覽和分析結果，原照片完全不碰。每張照片以「檔名＋大小＋修改時間」核對，
有變動的那幾張才重讀。放在 %LOCALAPPDATA%\\彗星星軌\\快取，超過上限時先刪最久沒用的資料夾。
"""
import hashlib, json, os, shutil, zlib
from concurrent.futures import ThreadPoolExecutor

import numpy as np

VERSION = 1                                    # 預覽、天空或飛機的算法改了就加 1，舊快取會自動作廢
LIMIT = 4e9
MAGIC = b"COMET1\0\0"


def home():
    return os.path.join(os.environ.get("LOCALAPPDATA") or os.path.expanduser("~"), "彗星星軌", "快取")


def _files():
    """{資料夾代號: [檔案路徑, …]}"""
    out = {}
    try:
        for e in os.scandir(home()):
            if e.is_file() and e.name.endswith((".photos", ".npz")):
                out.setdefault(e.name[:16], []).append(e.path)
    except OSError:
        pass
    return out


def _size(paths):
    n = 0
    for p in paths:
        try:
            n += os.path.getsize(p)
        except OSError:
            pass
    return n


def total():
    return sum(_size(v) for v in _files().values())


def _drop(paths):
    for p in paths:
        try:
            os.remove(p)
        except OSError:
            pass


def clear():
    for v in _files().values():
        _drop(v)


class Cache:
    def __init__(self, folder, files):
        self.tag = hashlib.md5(os.path.normcase(os.path.abspath(folder)).encode()).hexdigest()[:16]
        self.path = os.path.join(home(), self.tag + ".photos")
        self.stamp = []
        for f in files:
            s = os.stat(f)
            self.stamp.append([os.path.basename(f), s.st_size, s.st_mtime_ns])
        self.mark = hashlib.md5(json.dumps([VERSION, self.stamp]).encode()).hexdigest()

    # ---- 照片預覽
    def load(self, src):
        """回傳 {第幾張: (預覽 JPEG, 低解析亮度)}，只包含沒有變動的照片。"""
        try:
            with open(self.path, "rb") as f:
                if f.read(8) != MAGIC:
                    return {}
                h = json.loads(f.read(int.from_bytes(f.read(8), "little")))
                if h["version"] != VERSION or h["src"] != list(src):
                    return {}
                data = np.fromfile(f, np.uint8)
            os.utime(self.path)                                    # 記錄最近用過的時間
        except (OSError, ValueError, KeyError):
            return {}
        n, shape = len(h["stamp"]), h["low"]
        one = int(np.prod(shape))
        at = np.cumsum([n * one, *h["length"]])
        if len(data) != at[-1]:
            return {}
        where = {tuple(s): k for k, s in enumerate(h["stamp"])}

        def pick(i):
            k = where.get(tuple(self.stamp[i]))
            if k is None:
                return None
            low, buf = data[k * one:(k + 1) * one], data[at[k]:at[k + 1]]
            return (i, (buf, low.reshape(shape))) if zlib.crc32(buf, zlib.crc32(low)) == h["crc"][k] else None

        with ThreadPoolExecutor(8) as ex:
            return dict(r for r in ex.map(pick, range(len(self.stamp))) if r)

    def save(self, src, photos, low):
        """photos：每張的預覽 JPEG；low：低解析亮度。寫不進去就算了，不影響使用。"""
        tmp = f"{self.path}.{os.getpid()}.tmp"
        need = low.nbytes + sum(len(b) for b in photos)
        try:
            os.makedirs(home(), exist_ok=True)
            if need > LIMIT or shutil.disk_usage(home()).free < need + 5e9:
                return False
            photos = [np.ascontiguousarray(b).reshape(-1) for b in photos]
            with ThreadPoolExecutor(8) as ex:
                crc = list(ex.map(lambda i: zlib.crc32(photos[i], zlib.crc32(np.ascontiguousarray(low[i]))), range(len(photos))))
            h = json.dumps({"version": VERSION, "src": list(src), "stamp": self.stamp, "low": list(low.shape[1:]),
                            "length": [len(b) for b in photos], "crc": crc}).encode()
            with open(tmp, "wb") as f:
                f.write(MAGIC + len(h).to_bytes(8, "little") + h)
                np.ascontiguousarray(low).tofile(f)
                for b in photos:
                    b.tofile(f)
            os.replace(tmp, self.path)
        except OSError:
            _drop([tmp])
            return False
        self.trim()
        return True

    def trim(self):
        """超過上限時，先刪最久沒用的資料夾；正在用的不刪。"""
        def used(paths):
            try:
                return max(os.path.getmtime(p) for p in paths)
            except OSError:
                return 0

        every = _files()
        size = {k: _size(v) for k, v in every.items()}
        for k in sorted(every, key=lambda k: used(every[k])):
            if sum(size.values()) <= LIMIT:
                break
            if k != self.tag:
                _drop(every[k])
                size[k] = 0

    # ---- 分析結果（場景、天空範圍、飛機線）
    def _small(self, key):
        return os.path.join(home(), f"{self.tag}-{hashlib.md5(key.encode()).hexdigest()[:10]}.npz")

    def get(self, key):
        """照片有任何變動就不算數。"""
        try:
            with np.load(self._small(key), allow_pickle=False) as z:
                return {k: z[k] for k in z.files} if str(z["mark"]) == self.mark else None
        except Exception:                      # 沒有、寫到一半或壞掉都當作沒有
            return None

    def put(self, key, **arrays):
        path = self._small(key)
        tmp = f"{path}.{os.getpid()}.tmp"
        try:
            os.makedirs(home(), exist_ok=True)
            with open(tmp, "wb") as f:
                np.savez(f, mark=self.mark, **arrays)
            os.replace(tmp, path)
        except OSError:
            _drop([tmp])
