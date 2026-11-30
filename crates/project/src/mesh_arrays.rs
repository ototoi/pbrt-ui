//! Names of triangle mesh arrays that are inspected as one mesh asset.

const MESH_ARRAYS: [&str; 7] = ["P", "indices", "N", "S", "uv", "st", "faceIndices"];

/// Whether a parameter is one of the read-only arrays on a triangle mesh.
pub fn is_mesh_array(implementation: &str, name: &str) -> bool {
    implementation == "trianglemesh" && MESH_ARRAYS.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::is_mesh_array;

    #[test]
    fn identifies_trianglemesh_arrays_by_exact_name() {
        for name in ["P", "indices", "N", "S", "uv", "st", "faceIndices"] {
            assert!(is_mesh_array("trianglemesh", name), "{name}");
        }
        assert!(!is_mesh_array("bilinearmesh", "P"));
        assert!(!is_mesh_array("trianglemesh", "alpha"));
        assert!(!is_mesh_array("trianglemesh", "p"));
        assert!(!is_mesh_array("plymesh", "filename"));
    }
}
