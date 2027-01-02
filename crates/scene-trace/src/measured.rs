//! The tables of materials: the files of `measured` ones (Dupuy and Jakob
//! 2018), packed for measured.wgsl, and those of subsurface.rs.
use std::collections::BTreeMap;

/// 128 MiB, which every GPU takes in one binding.
const MAX_WORDS: usize = 1 << 25;
/// `MEASURED_BLOCK` in measured.wgsl.
const BLOCK: usize = 256;
/// Words that describe the axes, one `Table` in measured.wgsl, and a file.
const AXES: usize = 7;
const TABLE: usize = 5;
const HEADER: usize = AXES + 4 * TABLE;

/// One after the other, each from the start of a block. Floats are kept as
/// their bits.
#[derive(Debug, Default)]
pub(crate) struct Tables {
    pub words: Vec<u32>,
    /// The first block of each file, by name.
    known: BTreeMap<String, Result<u32, String>>,
    /// The same for `subsurface::table`, by the bits of g and eta.
    subsurface: BTreeMap<[u32; 2], u32>,
}

impl Tables {
    /// The first block of the file `name`, whose content is `bytes`.
    pub(crate) fn add(&mut self, name: &str, bytes: Option<&[u8]>) -> Result<u32, String> {
        if let Some(known) = self.known.get(name) {
            return known.clone();
        }
        let packed = bytes
            .ok_or_else(|| "it could not be read".to_owned())
            .and_then(pack);
        let first = packed.and_then(|packed| self.append(&packed));
        self.known.insert(name.into(), first.clone());
        first
    }

    /// The first block of a table of subsurface.rs.
    pub(crate) fn add_subsurface(
        &mut self,
        g: f32,
        eta: f32,
        table: &[f32],
    ) -> Result<u32, String> {
        let key = [g, eta].map(f32::to_bits);
        if let Some(known) = self.subsurface.get(&key) {
            return Ok(*known);
        }
        let first = self.append(bytemuck::cast_slice(table))?;
        self.subsurface.insert(key, first);
        Ok(first)
    }

    fn append(&mut self, packed: &[u32]) -> Result<u32, String> {
        let first = self.words.len().next_multiple_of(BLOCK);
        if first + packed.len() > MAX_WORDS {
            return Err("the tables of the materials take too much memory".into());
        }
        self.words.resize(first, 0);
        self.words.extend(packed);
        Ok((first / BLOCK) as u32)
    }
}

struct Field<'a> {
    kind: u8,
    shape: Vec<usize>,
    bytes: &'a [u8],
}

/// The fields of a tensor file.
fn fields(file: &[u8]) -> Result<BTreeMap<&[u8], Field<'_>>, String> {
    let mut rest = file;
    let mut take = |count: usize| {
        let (taken, after) = rest.split_at_checked(count).ok_or("it is cut short")?;
        rest = after;
        Ok::<_, String>(taken)
    };
    let number = |bytes: &[u8]| {
        let whole = bytes.iter().rev();
        whole.fold(0u64, |value, byte| value << 8 | u64::from(*byte))
    };
    if take(14)? != b"tensor_file\0\x01\0" {
        return Err("it is not a tensor file".into());
    }
    let mut fields = BTreeMap::new();
    for _ in 0..number(take(4)?) {
        let length = number(take(2)?) as usize;
        let name = take(length)?;
        let dimensions = number(take(2)?);
        let kind = take(1)?[0];
        let start = number(take(8)?);
        let mut shape = Vec::new();
        for _ in 0..dimensions {
            let size = usize::try_from(number(take(8)?)).map_err(|e| e.to_string())?;
            shape.push(size);
        }
        // Only these are read here.
        let size = match kind {
            1 => 1,
            10 => 4,
            _ => continue,
        };
        let bytes = shape
            .iter()
            .try_fold(size, |bytes: usize, size| bytes.checked_mul(*size))
            .and_then(|size| {
                let start = usize::try_from(start).ok()?;
                file.get(start..start.checked_add(size)?)
            })
            .ok_or("it is cut short")?;
        fields.insert(name, Field { kind, shape, bytes });
    }
    Ok(fields)
}

/// pbrt's "luminance" is not used: see `measured_direction`.
fn pack(file: &[u8]) -> Result<Vec<u32>, String> {
    let fields = fields(file)?;
    let floats = |name: &str| {
        let field = fields.get(name.as_bytes()).filter(|field| field.kind == 10);
        let field = field.ok_or_else(|| format!("it has no numbers for \"{name}\""))?;
        let values: Vec<_> = (field.bytes.as_chunks::<4>().0.iter())
            .map(|bytes| f32::from_le_bytes(*bytes))
            .collect();
        if !values.iter().all(|v| v.is_finite()) {
            return Err(format!("\"{name}\" is not finite"));
        }
        Ok((field.shape.as_slice(), values))
    };
    // What the other tables are given for.
    let axis = |name: &str| {
        let (shape, values) = floats(name)?;
        if shape.len() != 1 || values.is_empty() || values.windows(2).any(|v| v[0] >= v[1]) {
            return Err(format!("\"{name}\" is not a list of rising numbers"));
        }
        Ok::<_, String>(values)
    };
    let axes = [axis("phi_i")?, axis("theta_i")?, axis("wavelengths")?];
    let phi = &axes[0];
    let isotropic = phi.len() <= 2;
    if !isotropic {
        let turn = 2. * std::f32::consts::PI / (phi[phi.len() - 1] - phi[0]);
        if turn.round() != 1. {
            return Err("its directions are not all around".into());
        }
    }
    let jacobian = fields.get(&b"jacobian"[..]);
    if jacobian.is_none_or(|field| field.kind != 1 || field.bytes.len() != 1) {
        return Err("it has no \"jacobian\"".into());
    }
    let mut words = vec![0; HEADER];
    words[0] = u32::from(isotropic);
    for (index, axis) in axes.iter().enumerate() {
        words[1 + 2 * index] = axis.len() as u32;
        words[2 + 2 * index] = push(&mut words, axis);
    }
    let tables = [("ndf", 0), ("sigma", 0), ("vndf", 2)];
    let tables = tables.into_iter().chain([("spectra", 3)]);
    for (index, (name, given)) in tables.enumerate() {
        let (shape, values) = floats(name)?;
        let axes = &axes[..given];
        let sizes: Vec<_> = axes.iter().map(Vec::len).collect();
        let grid = match shape.strip_prefix(sizes.as_slice()) {
            Some(&[down, across]) if down > 1 && across > 1 => [across, down],
            _ => return Err(format!("\"{name}\" has the wrong shape")),
        };
        if values.iter().any(|v| *v < 0.) && name != "spectra" {
            return Err(format!("\"{name}\" is negative"));
        }
        let mut table = table(&mut words, grid, values, given == 2);
        if given == 3 {
            // One color after the other: they are read together.
            let colors = axes[2].len();
            let square = grid[0] * grid[1];
            let block = &words[table[0] as usize..];
            let mixed: Vec<_> = (0..block.len())
                .map(|at| {
                    let (slice, inside) = (at / (square * colors), at % (square * colors));
                    let (place, color) = (inside / colors, inside % colors);
                    f32::from_bits(block[(slice * colors + color) * square + place])
                })
                .collect();
            words.truncate(table[0] as usize);
            table[0] = push(&mut words, &mixed);
        }
        words[AXES + index * TABLE..][..TABLE].copy_from_slice(&table);
    }
    Ok(words)
}

/// Where `values` start after they are appended.
fn push(words: &mut Vec<u32>, values: &[f32]) -> u32 {
    let first = words.len() as u32;
    words.extend(values.iter().map(|v| v.to_bits()));
    first
}

/// Append `values` as pbrt's `PiecewiseLinear2D`, and return what describes it.
/// Those that are not `sampled` stay as they are.
fn table(
    words: &mut Vec<u32>,
    [across, down]: [usize; 2],
    mut values: Vec<f32>,
    sampled: bool,
) -> [u32; TABLE] {
    let (mut marginal, mut conditional) = (Vec::new(), Vec::new());
    let densities = if sampled { &mut values[..] } else { &mut [] };
    for slice in densities.chunks_exact_mut(across * down) {
        let first = conditional.len();
        let mut rows = Vec::with_capacity(down);
        for row in slice.chunks_exact(across) {
            let sums = running(row.iter().map(|v| f64::from(*v)));
            rows.push(sums[across - 1]);
            conditional.extend(sums);
        }
        let sums = running(rows.iter().copied());
        let total = sums[down - 1];
        let scale = if total > 0. { 1. / total } else { 1. };
        marginal.extend(sums.iter().map(|v| v * scale));
        conditional[first..].iter_mut().for_each(|v| *v *= scale);
        let scale = scale as f32;
        slice.iter_mut().for_each(|v| *v *= scale);
    }
    let single = |values: Vec<f64>| values.iter().map(|v| *v as f32).collect::<Vec<_>>();
    [
        push(words, &values),
        push(words, &single(marginal)),
        push(words, &single(conditional)),
        across as u32,
        down as u32,
    ]
}

/// The integral up to each of `values`, with straight lines between them.
fn running(values: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut last = None;
    let mut sum = 0.;
    values
        .map(|value| {
            sum += last.map_or(0., |last: f64| 0.5 * (last + value));
            last = Some(value);
            sum
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BRUSHED: &[u8] = include_bytes!("../tests/reference/brushed.bsdf");

    #[test]
    fn a_file_is_packed_once() {
        let mut measured = Tables::default();
        assert_eq!(measured.add("a", Some(BRUSHED)), Ok(0));
        let one = measured.words.len();
        assert_eq!(measured.add("a", Some(BRUSHED)), Ok(0));
        assert_eq!(measured.words.len(), one);
        let second = measured.add("b", Some(BRUSHED)).unwrap() as usize;
        assert_eq!(second, one.div_ceil(BLOCK));
        assert_eq!(measured.words[second * BLOCK..], measured.words[..one]);
    }

    #[test]
    fn sampled_tables_integrate_to_one() {
        let words = pack(BRUSHED).unwrap();
        for index in [2] {
            let table = &words[AXES + index * TABLE..][..TABLE];
            let slices = words[1] * words[3];
            assert!(slices > 1);
            for slice in 0..slices {
                let last = table[1] + (slice + 1) * table[4] - 1;
                let whole = f32::from_bits(words[last as usize]);
                assert!((whole - 1.).abs() < 1e-6, "{index} {slice}: {whole}");
            }
        }
    }

    #[test]
    fn a_broken_file_is_an_error() {
        let find = |name: &[u8]| BRUSHED.windows(name.len()).position(|w| w == name).unwrap();
        let mut measured = Tables::default();
        assert!(measured.add("missing", None).is_err());
        for length in [0, 10, 100, find(b"spectra") + 20, BRUSHED.len() - 1] {
            assert!(pack(&BRUSHED[..length]).is_err(), "{length}");
        }
        for name in [&b"ndf"[..], b"theta_i", b"jacobian", b"spectra"] {
            let mut renamed = BRUSHED.to_vec();
            renamed[find(name)] = b'x';
            assert!(pack(&renamed).is_err());
        }
        // The size of the first dimension, and more than there is memory for.
        let shape = find(b"spectra") + 7 + 2 + 1 + 8;
        for size in [1u64, u64::MAX] {
            let mut resized = BRUSHED.to_vec();
            resized[shape..shape + 8].copy_from_slice(&size.to_le_bytes());
            assert!(pack(&resized).is_err());
        }
        assert!(measured.words.is_empty());
    }
}
