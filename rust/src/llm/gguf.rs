// SPDX-License-Identifier: GPL-2.0-only
//! GGUF, the file format of llama.cpp: a header of named values and a list
//! of tensors (name, shape, type, place), then the tensors' bytes.
//! Only the header is read here; it may be a prefix of the file.

use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug, Clone)]
pub enum Value {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(Vec<u8>),
    /// arrays of numbers or booleans, widened
    Ints(Vec<i64>),
    Floats(Vec<f64>),
    Strs(Vec<Vec<u8>>),
}

impl Value {
    pub fn int(&self) -> Option<i64> {
        match self {
            Value::Int(v) => Some(*v),
            Value::Bool(b) => Some(*b as i64),
            _ => None,
        }
    }
    pub fn float(&self) -> Option<f64> {
        match self {
            Value::Float(v) => Some(*v),
            Value::Int(v) => Some(*v as f64),
            _ => None,
        }
    }
    pub fn ints(&self) -> Option<&[i64]> {
        match self {
            Value::Ints(v) => Some(v),
            _ => None,
        }
    }
}

/// ggml's tensor types used by the models we run
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    F32,
    F16,
    Q4_0,
    Q8_0,
    Q2_0,
    /// Q2_0 whose four levels are -3, -1, 1, 3 times the scale (a model
    /// says so in its header; the tensor type in the file is Q2_0)
    Q2S,
    Q4_K,
    Other(u32),
}

impl Kind {
    pub fn from(t: u32) -> Kind {
        match t {
            0 => Kind::F32,
            1 => Kind::F16,
            2 => Kind::Q4_0,
            8 => Kind::Q8_0,
            12 => Kind::Q4_K,
            42 => Kind::Q2_0,
            t => Kind::Other(t),
        }
    }
    /// (elements per block, bytes per block)
    pub fn block(self) -> (usize, usize) {
        match self {
            Kind::F32 => (1, 4),
            Kind::F16 => (1, 2),
            Kind::Q4_0 => (32, 18),
            Kind::Q8_0 => (32, 34),
            Kind::Q2_0 | Kind::Q2S => (64, 18),
            Kind::Q4_K => (256, 144),
            Kind::Other(_) => (1, 0),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Tensor {
    pub name: String,
    /// ggml order: dims[0] is the length of a row
    pub dims: Vec<u64>,
    pub kind: Kind,
    /// from the start of the file
    pub offset: u64,
}

impl Tensor {
    pub fn row_len(&self) -> usize {
        self.dims[0] as usize
    }
    pub fn rows(&self) -> usize {
        self.dims[1..].iter().product::<u64>() as usize
    }
    pub fn row_bytes(&self) -> usize {
        let (n, b) = self.kind.block();
        self.row_len() / n * b
    }
    pub fn bytes(&self) -> usize {
        self.row_bytes() * self.rows()
    }
}

pub struct Header {
    pub values: Vec<(String, Value)>,
    pub tensors: Vec<Tensor>,
    /// where the tensors' bytes begin
    pub data: u64,
}

impl Header {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.values.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
    pub fn tensor(&self, name: &str) -> Option<&Tensor> {
        self.tensors.iter().find(|t| t.name == name)
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], &'static str> {
        let end = self.at.checked_add(n).ok_or("GGUF: too long")?;
        let s = self.b.get(self.at..end).ok_or("GGUF: the header is cut short")?;
        self.at = end;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32, &'static str> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, &'static str> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn bytes(&mut self) -> Result<&'a [u8], &'static str> {
        let n = self.u64()? as usize;
        self.take(n)
    }
    fn scalar(&mut self, t: u32) -> Result<Value, &'static str> {
        Ok(match t {
            0 => Value::Int(self.take(1)?[0] as i64),
            1 => Value::Int(self.take(1)?[0] as i8 as i64),
            2 => Value::Int(u16::from_le_bytes(self.take(2)?.try_into().unwrap()) as i64),
            3 => Value::Int(i16::from_le_bytes(self.take(2)?.try_into().unwrap()) as i64),
            4 => Value::Int(self.u32()? as i64),
            5 => Value::Int(self.u32()? as i32 as i64),
            6 => Value::Float(f32::from_bits(self.u32()?) as f64),
            7 => Value::Bool(self.take(1)?[0] != 0),
            8 => Value::Str(self.bytes()?.to_vec()),
            10 => Value::Int(self.u64()? as i64),
            11 => Value::Int(self.u64()? as i64),
            12 => Value::Float(f64::from_bits(self.u64()?)),
            _ => return Err("GGUF: unknown value type"),
        })
    }
    fn value(&mut self, t: u32) -> Result<Value, &'static str> {
        if t != 9 {
            return self.scalar(t);
        }
        let et = self.u32()?;
        let n = self.u64()? as usize;
        if n > self.b.len() {
            return Err("GGUF: array too long");
        }
        Ok(match et {
            8 => {
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(self.bytes()?.to_vec());
                }
                Value::Strs(v)
            }
            6 | 12 => {
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(self.scalar(et)?.float().unwrap());
                }
                Value::Floats(v)
            }
            9 => return Err("GGUF: nested arrays"),
            _ => {
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(self.scalar(et)?.int().ok_or("GGUF: bad array")?);
                }
                Value::Ints(v)
            }
        })
    }
}

/// Reads the header from the first bytes of a GGUF file.
pub fn parse(b: &[u8]) -> Result<Header, &'static str> {
    let mut r = Reader { b, at: 0 };
    if r.take(4)? != b"GGUF" {
        return Err("not a GGUF file");
    }
    let version = r.u32()?;
    if version < 2 {
        return Err("GGUF version 1 is not supported");
    }
    let n_tensors = r.u64()? as usize;
    let n_values = r.u64()? as usize;
    let mut values = Vec::new();
    for _ in 0..n_values {
        let key = String::from_utf8_lossy(r.bytes()?).into_owned();
        let t = r.u32()?;
        let v = r.value(t)?;
        values.push((key, v));
    }
    let mut tensors = Vec::with_capacity(n_tensors.min(100_000));
    for _ in 0..n_tensors {
        let name = String::from_utf8_lossy(r.bytes()?).into_owned();
        let nd = r.u32()? as usize;
        if nd == 0 || nd > 4 {
            return Err("GGUF: bad tensor shape");
        }
        let mut dims = Vec::with_capacity(nd);
        for _ in 0..nd {
            dims.push(r.u64()?);
        }
        let kind = Kind::from(r.u32()?);
        let offset = r.u64()?;
        tensors.push(Tensor { name, dims, kind, offset });
    }
    let align = values
        .iter()
        .find(|(k, _)| k == "general.alignment")
        .and_then(|(_, v)| v.int())
        .unwrap_or(32) as u64;
    let data = (r.at as u64).div_ceil(align) * align;
    for t in &mut tensors {
        t.offset += data;
    }
    Ok(Header { values, tensors, data })
}
