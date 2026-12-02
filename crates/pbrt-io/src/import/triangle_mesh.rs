use mesh::{Mesh, Positions};
use scene_parse::Directive;

pub(super) fn triangle_mesh(
    directive: &Directive,
) -> std::result::Result<Option<(Mesh, Vec<usize>)>, String> {
    let mut consumed = Vec::new();
    let position_parameter = take_parameter(directive, "P", &mut consumed)
        .ok_or_else(|| "missing P positions".to_owned())?;
    if !matches!(position_parameter.value_type.as_str(), "point3" | "point") {
        return Err("P must be a point3 array".into());
    }
    let positions = floats(position_parameter)?;
    if positions.is_empty() || positions.len() % 3 != 0 {
        return Err("P must contain complete point3 values".into());
    }
    let positions = Positions::F64(
        positions
            .chunks_exact(3)
            .map(|p| [p[0], p[1], p[2]])
            .collect(),
    );
    let vertex_count = match &positions {
        Positions::F64(values) => values.len(),
        Positions::F32(_) => unreachable!(),
    };

    let mut mesh = Mesh {
        positions,
        ..Mesh::default()
    };
    if let Some(parameter) = take_parameter(directive, "indices", &mut consumed) {
        if parameter.value_type != "integer" {
            return Err("indices must be an integer array".into());
        }
        let indices = integers::<u32>(parameter)?;
        if indices.is_empty() || indices.len() % 3 != 0 {
            return Err("indices must contain complete triangles".into());
        }
        mesh.triangles = indices
            .chunks_exact(3)
            .map(|face| [face[0], face[1], face[2]])
            .collect();
    } else if vertex_count == 3 {
        mesh.triangles.push([0, 1, 2]);
    } else {
        return Err("indices are required unless P has exactly three points".into());
    }

    if let Some(parameter) = take_parameter(directive, "N", &mut consumed) {
        if !matches!(parameter.value_type.as_str(), "normal3" | "normal") {
            return Err("N must be a normal3 array".into());
        }
        let values = floats(parameter)?;
        mesh.normals = Some(triples(values, "N")?);
    }
    if let Some(parameter) = take_parameter(directive, "S", &mut consumed) {
        if !matches!(
            parameter.value_type.as_str(),
            "vector3" | "vector" | "normal3" | "normal"
        ) {
            return Err("S must be a vector3 array".into());
        }
        mesh.tangents = Some(triples(floats(parameter)?, "S")?);
    }
    // r4 reads "uv" and falls back to the legacy "st"; both are consumed.
    let uv = take_parameter(directive, "uv", &mut consumed);
    let st = take_parameter(directive, "st", &mut consumed);
    if let Some(parameter) = uv.or(st) {
        if !matches!(parameter.value_type.as_str(), "point2" | "vector2") {
            return Err("uv must be a point2 array".into());
        }
        let values = floats(parameter)?;
        mesh.uvs = Some(pairs(values, "uv")?);
    }
    if let Some(parameter) = take_parameter(directive, "faceIndices", &mut consumed) {
        if parameter.value_type != "integer" {
            return Err("faceIndices must be an integer array".into());
        }
        mesh.face_indices = Some(integers::<i32>(parameter)?);
    }
    mesh.validate().map_err(|error| error.to_string())?;
    Ok(Some((mesh, consumed)))
}

fn take_parameter<'a>(
    directive: &'a Directive,
    name: &str,
    consumed: &mut Vec<usize>,
) -> Option<&'a scene_parse::Parameter> {
    directive
        .parameters
        .iter()
        .enumerate()
        .find_map(|(index, parameter)| {
            if !consumed.contains(&index) && parameter.matches(name) {
                consumed.push(index);
                Some(parameter)
            } else {
                None
            }
        })
}

fn floats(parameter: &scene_parse::Parameter) -> std::result::Result<Vec<f64>, String> {
    parameter
        .values
        .iter()
        .map(|value| {
            value
                .as_float()
                .filter(|value| value.is_finite())
                .ok_or_else(|| {
                    format!(
                        "{} contains a nonfinite or nonnumeric value",
                        parameter.name
                    )
                })
        })
        .collect()
}

fn triples(values: Vec<f64>, name: &str) -> std::result::Result<Vec<[f32; 3]>, String> {
    if !values.len().is_multiple_of(3) {
        return Err(format!("{name} must contain complete triples"));
    }
    Ok(values
        .chunks_exact(3)
        .map(|value| [value[0] as f32, value[1] as f32, value[2] as f32])
        .collect())
}

fn pairs(values: Vec<f64>, name: &str) -> std::result::Result<Vec<[f32; 2]>, String> {
    if !values.len().is_multiple_of(2) {
        return Err(format!("{name} must contain complete pairs"));
    }
    Ok(values
        .chunks_exact(2)
        .map(|value| [value[0] as f32, value[1] as f32])
        .collect())
}

fn integers<T>(parameter: &scene_parse::Parameter) -> std::result::Result<Vec<T>, String>
where
    T: TryFrom<i64>,
{
    parameter
        .value_tokens
        .iter()
        .map(|value| {
            value
                .parse::<i64>()
                .ok()
                .and_then(|value| T::try_from(value).ok())
                .ok_or_else(|| format!("{} contains an out-of-range integer", parameter.name))
        })
        .collect()
}
