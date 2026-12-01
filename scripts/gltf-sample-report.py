#!/usr/bin/env python3
"""Build an HTML report of glTF Sample Assets imports and previews."""
import argparse
import html
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[1]


def cli_path():
    found = shutil.which("pbrt-ui-ctl")
    if found:
        return found
    return str(ROOT / "target" / "debug" / "pbrt-ui-ctl")


def invoke(endpoint, *args, timeout=180):
    result = subprocess.run([cli_path(), "--endpoint", str(endpoint), "--json", *map(str, args)],
                            capture_output=True, text=True, timeout=timeout)
    if result.returncode:
        raise RuntimeError(result.stderr.strip() or result.stdout.strip())
    return json.loads(result.stdout)


# The built-in Object Instance preset (`create_preset`).
OBJECT_INSTANCE_PRESET = "a62d8a1c-f165-40f7-adef-c5d3bf027006"

# Variants in the order tried: plain files first, compressed ones last.
VARIANTS = ("glTF-Binary", "glTF", "glTF-Embedded", "glTF-Quantized")


def models_under(assets):
    for metadata in sorted(assets.rglob("metadata.json")):
        directory = metadata.parent
        models = [p for variant in VARIANTS for p in sorted((directory / variant).glob("*"))
                  if p.is_file() and p.suffix.lower() in (".gltf", ".glb")]
        if models:
            try:
                details = json.loads(metadata.read_text(encoding="utf-8"))
                name = details.get("name") or directory.name
                screenshot = details.get("previewImage") or details.get("screenshot")
            except (OSError, ValueError):
                name, screenshot = directory.name, None
            yield directory.name, name, models[0], (directory / screenshot if screenshot else None)


def gltf_json(source):
    data = source.read_bytes()
    if source.suffix.lower() == ".glb":
        length = int.from_bytes(data[12:16], "little")
        return json.loads(data[20:20 + length])
    return json.loads(data)


def multiply(a, b):
    """4×4 column-major matrices, as glTF stores them."""
    return [sum(a[k * 4 + r] * b[c * 4 + k] for k in range(4)) for c in range(4) for r in range(4)]


def local_matrix(node):
    if "matrix" in node:
        return node["matrix"]
    x, y, z, w = node.get("rotation", [0, 0, 0, 1])
    sx, sy, sz = node.get("scale", [1, 1, 1])
    tx, ty, tz = node.get("translation", [0, 0, 0])
    rotation = [1 - 2 * (y * y + z * z), 2 * (x * y + z * w), 2 * (x * z - y * w), 0,
                2 * (x * y - z * w), 1 - 2 * (x * x + z * z), 2 * (y * z + x * w), 0,
                2 * (x * z + y * w), 2 * (y * z - x * w), 1 - 2 * (x * x + y * y), 0,
                0, 0, 0, 1]
    scaled = [v * s for s, column in zip((sx, sy, sz, 1), range(4)) for v in rotation[column * 4:column * 4 + 4]]
    scaled[12:15] = [tx, ty, tz]
    return scaled


def model_bounds(source):
    """World-space bounds of the default scene, from the POSITION min/max."""
    root = gltf_json(source)
    nodes, meshes, accessors = root.get("nodes", []), root.get("meshes", []), root.get("accessors", [])
    scenes = root.get("scenes", [])
    roots = scenes[root.get("scene", 0)].get("nodes", []) if scenes else range(len(nodes))
    low, high = [float("inf")] * 3, [float("-inf")] * 3
    stack = [(index, [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1], 0) for index in roots]
    while stack:
        index, parent, depth = stack.pop()
        if depth > 256 or index >= len(nodes):
            continue
        node = nodes[index]
        world = multiply(parent, local_matrix(node))
        for primitive in meshes[node["mesh"]]["primitives"] if "mesh" in node else []:
            accessor = accessors[primitive.get("attributes", {}).get("POSITION", -1)] \
                if primitive.get("attributes", {}).get("POSITION") is not None else {}
            if "min" not in accessor or "max" not in accessor:
                continue
            for corner in range(8):
                p = [accessor["max" if corner >> axis & 1 else "min"][axis] for axis in range(3)]
                q = [sum(world[k * 4 + r] * v for k, v in enumerate(p + [1])) for r in range(3)]
                low = [min(a, b) for a, b in zip(low, q)]
                high = [max(a, b) for a, b in zip(high, q)]
        stack.extend((child, world, depth + 1) for child in node.get("children", []))
    if low[0] == float("inf"):
        return [-1, -1, -1], [1, 1, 1]
    return low, high


def framed_view(low, high):
    """A view camera looking at the bounds from the front (+Z), above."""
    center = [(a + b) / 2 for a, b in zip(low, high)]
    radius = max(sum((b - a) ** 2 for a, b in zip(low, high)) ** 0.5 / 2, 1e-3)
    direction = [0.35, 0.3, 1.0]
    length = sum(v * v for v in direction) ** 0.5
    distance = radius / 0.34 * 1.1  # sin(20°): the fov's half-angle, with a margin.
    eye = [c + d / length * distance for c, d in zip(center, direction)]
    # The project is right-handed: the view mirrors like its camera does.
    return {"eye": eye, "target": center, "up": [0, 1, 0], "projection": "perspective",
            "fov_y_degrees": 40, "near": distance / 1000, "far": distance * 100,
            "mirror": True}


def diagnostics(result):
    entries = result.get("diagnostics", [])
    counts = {}
    for item in entries:
        code = item.get("code", "unknown")
        counts[code] = counts.get(code, 0) + 1
    return counts


def image_job(endpoint, command, destination):
    job = invoke(endpoint, "project", command, "--camera", "view", "--wait",
                 "--timeout-ms", "3600000", timeout=3605)
    if job.get("state") != "succeeded":
        raise RuntimeError(job.get("error", {}).get("message", f"{command} failed"))
    # A render also leaves progress images, logs and its package: take the
    # final image (the last PNG that is not partial).
    images = []
    for artifact_id in job.get("artifacts", []):
        artifact = invoke(endpoint, "artifact", artifact_id)
        if artifact.get("mime") == "image/png":
            images.append((not artifact.get("metadata", {}).get("partial", False), artifact_id))
    final = [artifact_id for complete, artifact_id in images if complete] or \
        [artifact_id for _, artifact_id in images]
    if not final:
        raise RuntimeError(f"{command} produced no image artifact")
    # Export is a job of its own: wait for it, and never keep a stale image
    # from an earlier run (export does not overwrite).
    destination.unlink(missing_ok=True)
    exported = invoke(endpoint, "export", final[-1], destination, "--wait",
                      "--timeout-ms", "600000", timeout=605)
    if exported.get("state") != "succeeded" or not destination.is_file():
        raise RuntimeError(exported.get("error", {}).get("message", "image export failed"))


def run_model(endpoint, output, name, source, render):
    row = {"name": name, "source": source, "ok": False, "warnings": {},
           "lit": None, "render": None, "error": None}
    with tempfile.TemporaryDirectory(prefix="pbrt-ui-gltf-report-") as temporary:
        project = Path(temporary) / "project"
        ours = None
        try:
            # glTF's own axes in a +Y-up right-handed project, so the bounds
            # read from the file frame the model as placed.
            created = invoke(endpoint, "project", "new", project, "--title", name, "--up", "+Y",
                             "--handedness", "right", "--wait", timeout=180)
            if created.get("state") != "succeeded":
                raise RuntimeError(created.get("error", {}).get("message", "project new failed"))
            ours = created.get("result", {}).get("project", {}).get("project_id")
            imported = invoke(endpoint, "project", "import-gltf", source, "--axes", "gltf",
                              "--wait", "--timeout-ms", "600000", timeout=605)
            if imported.get("state") != "succeeded":
                raise RuntimeError(imported.get("error", {}).get("message", "import failed"))
            result = imported.get("result", {})
            row["warnings"] = diagnostics(result)
            objects = [item for item in result.get("created", [])
                       if str(item.get("location", "")).endswith(".object")]
            if not objects:
                raise RuntimeError("import produced no object definition")
            # Rest the model on the default floor (y = 0): the instance moves
            # to the view's look-at point, and the camera follows.
            low, high = model_bounds(source)
            lift = -low[1]
            scene = next(s for s in invoke(endpoint, "project", "scenes")["scenes"] if s["active"])
            invoke(endpoint, "project", "apply", json.dumps([{
                "kind": "create_preset", "preset": OBJECT_INSTANCE_PRESET,
                "parent": scene["id"], "definition": objects[0]["id"],
                "view": {"position": [0, lift + 1, 1], "look_at": [0, lift, 0]},
            }]))
            low, high = [low[0], 0, low[2]], [high[0], high[1] + lift, high[2]]
            invoke(endpoint, "project", "view", json.dumps(framed_view(low, high)),
                   "--mode", "lit", "--size", "640x480")
            image_dir = output / "images"
            image_dir.mkdir(parents=True, exist_ok=True)
            lit = image_dir / f"{safe_name(name)}-lit.png"
            image_job(endpoint, "capture", lit)
            row["lit"] = lit.relative_to(output).as_posix()
            if render:
                rendered = image_dir / f"{safe_name(name)}-render.png"
                image_job(endpoint, "render", rendered)
                row["render"] = rendered.relative_to(output).as_posix()
            row["ok"] = True
        except Exception as error:  # Continue so one bad model does not hide later results.
            row["error"] = str(error)
        finally:
            # Close only the report's own project: when `project new` was
            # refused (say, the host's project has unsaved edits), the active
            # project is the user's and must stay as it is.
            try:
                state = invoke(endpoint, "project", "state")
                active = (state.get("context") or {}).get("project") or {}
                if ours and active.get("project_id") == ours:
                    invoke(endpoint, "project", "close", "--discard-unsaved", timeout=60)
            except Exception:
                pass
    return row


def safe_name(name):
    return "".join(c if c.isalnum() or c in "-_" else "_" for c in name).strip("_") or "model"


def render_html(rows, output, assets):
    def image_cell(path, alt):
        if not path:
            return "—"
        return f'<a href="{html.escape(path, quote=True)}"><img loading="lazy" src="{html.escape(path, quote=True)}" alt="{html.escape(alt, quote=True)}"></a>'

    body = []
    for row in rows:
        source = row["source"]
        reference = os.path.relpath(source, output)
        screenshot = row.get("screenshot")
        screenshot_link = os.path.relpath(screenshot, output) if screenshot else None
        warning_text = "<br>".join(f"{html.escape(k)}: {v}" for k, v in sorted(row["warnings"].items())) or "—"
        status = "succeeded" if row["ok"] else "failed"
        if row["error"]:
            status += f'<br><small>{html.escape(row["error"])}</small>'
        body.append("<tr>" + "".join([
            f"<td>{html.escape(row['name'])}</td>", f'<td><a href="{html.escape(reference, quote=True)}">{html.escape(source.name)}</a></td>',
            f"<td>{status}</td>", f"<td>{warning_text}</td>",
            f"<td>{image_cell(row['lit'], 'Lit capture')}</td>",
            f"<td>{image_cell(row['render'], 'PBRT render')}</td>",
            f"<td>{image_cell(screenshot_link, 'Sample screenshot')}</td>",
        ]) + "</tr>")
    document = """<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>glTF sample report</title><style>body{font:14px system-ui;margin:2rem}table{border-collapse:collapse;width:100%}th,td{border:1px solid #bbb;padding:.5rem;text-align:left;vertical-align:top}img{max-width:240px;max-height:180px;object-fit:contain}small{color:#a00}</style><h1>glTF Sample Assets report</h1><p>Assets: """ + html.escape(str(assets)) + "</p><table><thead><tr><th>Model</th><th>Input</th><th>Import</th><th>Warnings by code</th><th>Lit</th><th>Render</th><th>Reference</th></tr></thead><tbody>" + "".join(body) + "</tbody></table></html>"
    (output / "index.html").write_text(document, encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--assets", type=Path, help="glTF-Sample-Assets/Models directory")
    parser.add_argument("--out", type=Path, help="report output directory")
    parser.add_argument("--endpoint", type=Path, help="running pbrt-ui-host control socket")
    parser.add_argument("--render", default="",
                        help="comma-separated model folder (or display) names to render")
    args = parser.parse_args()
    if args.assets is None:
        parser.print_help()
        return 0
    if args.out is None or args.endpoint is None:
        parser.error("--out and --endpoint are required with --assets")
    assets = args.assets.resolve()
    output = args.out.resolve()
    output.mkdir(parents=True, exist_ok=True)
    selected = {item.strip() for item in args.render.split(",") if item.strip()}
    rows = []
    for folder, name, source, screenshot in models_under(assets):
        # --render takes the sample's folder name or its display name.
        row = run_model(args.endpoint, output, name, source, bool({folder, name} & selected))
        row["screenshot"] = screenshot if screenshot and screenshot.is_file() else None
        rows.append(row)
        print(f"{name}: {'ok' if row['ok'] else 'failed'}", flush=True)
    render_html(rows, output, assets)
    print(f"Wrote {output / 'index.html'} ({len(rows)} models)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
