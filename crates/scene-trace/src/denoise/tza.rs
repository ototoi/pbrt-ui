//! The files Open Image Denoise keeps its trained weights in.
use half::f16;
use std::collections::BTreeMap;

pub(super) struct Tensor {
    pub dims: Vec<usize>,
    pub values: Vec<f16>,
}

pub(super) fn parse(bytes: &[u8]) -> Result<BTreeMap<String, Tensor>, String> {
    read(bytes).ok_or_else(|| "the denoiser's weights are damaged".into())
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let taken = self.bytes.get(self.at..)?.get(..count)?;
        self.at += count;
        Some(taken)
    }

    /// Little-endian.
    fn number(&mut self, bytes: usize) -> Option<usize> {
        let digits = self.take(bytes)?.iter().rev();
        usize::try_from(digits.fold(0, |n, byte| n << 8 | u64::from(*byte))).ok()
    }
}

fn read(bytes: &[u8]) -> Option<BTreeMap<String, Tensor>> {
    let mut reader = Reader { bytes, at: 0 };
    // The magic number, then version 2.
    if reader.number(2)? != 0x41d7 || reader.number(1)? != 2 {
        return None;
    }
    reader.number(1)?;
    reader.at = reader.number(8)?;
    let count = reader.number(4)?;
    let mut tensors = BTreeMap::new();
    for _ in 0..count {
        let length = reader.number(2)?;
        let name = String::from_utf8(reader.take(length)?.to_vec()).ok()?;
        let axes = reader.number(1)?;
        let dims: Vec<_> = (0..axes).map(|_| reader.number(4)).collect::<Option<_>>()?;
        let layout = reader.take(axes)?;
        if !matches!(layout, b"oihw" | b"x") || reader.take(1)? != b"h" {
            return None;
        }
        let start = reader.number(8)?;
        let size = dims.iter().try_fold(2usize, |n, dim| n.checked_mul(*dim))?;
        let values = bytes.get(start..)?.get(..size)?;
        let values = values.as_chunks().0.iter().map(|b| f16::from_le_bytes(*b));
        let values = values.collect();
        tensors.insert(name, Tensor { dims, values });
    }
    Some(tensors)
}

#[test]
fn weights_are_read_and_damage_is_noticed() {
    let small = include_bytes!("../../assets/rt_hdr_alb_nrm_small.tza");
    let tensors = parse(small).unwrap();
    assert_eq!(tensors.len(), 32);
    assert_eq!(tensors["enc_conv0.weight"].dims, [32, 9, 3, 3]);
    assert_eq!(tensors["enc_conv0.weight"].values.len(), 32 * 9 * 9);
    assert_eq!(tensors["dec_conv0.bias"].dims, [3]);
    let all = tensors.values().flat_map(|tensor| &tensor.values);
    assert!(all.clone().all(|v| v.is_finite()) && all.clone().any(|v| v.to_f32() != 0.));
    assert!(parse(&small[..small.len() / 2]).is_err());
    assert!(parse(&small[1..]).is_err());
    assert!(parse(&[]).is_err());
}
