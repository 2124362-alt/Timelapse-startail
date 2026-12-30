//! 讀寫 .npy，用來和 Python 版交換資料、比對結果。
use crate::Res;

pub struct Npy {
    pub shape: Vec<usize>,
    pub kind: String,
    pub data: Vec<u8>,
}

pub fn read(path: &str) -> Res<Npy> { parse(&std::fs::read(path).map_err(|e| format!("{path}: {e}"))?) }

pub fn parse(b: &[u8]) -> Res<Npy> {
    if b.len() < 12 || &b[..6] != b"\x93NUMPY" {
        return Err("不是 npy".into());
    }
    let (n, at) = if b[6] == 1 {
        (u16::from_le_bytes([b[8], b[9]]) as usize, 10)
    } else {
        (u32::from_le_bytes([b[8], b[9], b[10], b[11]]) as usize, 12)
    };
    let h = String::from_utf8_lossy(b.get(at..at + n).ok_or("npy 標頭")?).to_string();
    let pick = |a: &str, z: &str| {
        let i = h.find(a)? + a.len();
        Some(h[i..i + h[i..].find(z)?].to_string())
    };
    let kind = pick("'descr': '", "'").ok_or("npy 標頭")?;
    let shape = pick("'shape': (", ")").ok_or("npy 標頭")?;
    let shape = shape.split(',').filter_map(|s| s.trim().parse().ok()).collect();
    Ok(Npy { shape, kind, data: b[at + n..].to_vec() })
}

impl Npy {
    /// 字串（numpy 的 <U）。
    pub fn text(&self) -> String {
        self.data.chunks_exact(4).filter_map(|c| char::from_u32(u32::from_le_bytes(c.try_into().unwrap()))).filter(|&c| c != '\0').collect()
    }
    pub fn f64s(&self) -> Vec<f64> {
        match self.kind.as_str() {
            "<f8" => self.data.chunks_exact(8).map(|c| f64::from_le_bytes(c.try_into().unwrap())).collect(),
            "<f4" => self.data.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap()) as f64).collect(),
            "<i8" => self.data.chunks_exact(8).map(|c| i64::from_le_bytes(c.try_into().unwrap()) as f64).collect(),
            _ => self.data.iter().map(|&v| v as f64).collect(),
        }
    }
}

pub trait Item: Copy {
    const KIND: &'static str;
    fn put(self, out: &mut Vec<u8>);
}
macro_rules! item {
    ($t:ty, $k:expr) => {
        impl Item for $t {
            const KIND: &'static str = $k;
            fn put(self, out: &mut Vec<u8>) {
                out.extend_from_slice(&self.to_le_bytes());
            }
        }
    };
}
item!(u8, "|u1");
item!(f32, "<f4");
item!(f64, "<f8");
item!(i64, "<i8");

pub fn write<T: Item>(path: &str, shape: &[usize], d: &[T]) -> Res<()> {
    std::fs::write(path, bytes(shape, d)).map_err(|e| format!("{path}: {e}"))
}
pub fn bytes<T: Item>(shape: &[usize], d: &[T]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(std::mem::size_of_val(d));
    for &v in d { v.put(&mut raw); }
    assert_eq!(shape.iter().product::<usize>(), d.len());
    pack(T::KIND, shape, &raw)
}
/// 任何型別代號；raw 是已經排好的位元組。
pub fn pack(kind: &str, shape: &[usize], raw: &[u8]) -> Vec<u8> {
    let s: String = shape.iter().map(|v| format!("{v},")).collect();
    let mut h = format!("{{'descr': '{}', 'fortran_order': False, 'shape': ({s}), }}", kind);
    while (h.len() + 11) % 64 != 0 {
        h.push(' ');
    }
    h.push('\n');
    let mut out = b"\x93NUMPY\x01\x00".to_vec();
    out.extend_from_slice(&(h.len() as u16).to_le_bytes());
    out.extend_from_slice(h.as_bytes());
    out.extend_from_slice(raw);
    out
}
