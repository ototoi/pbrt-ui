# pbrt-ui

A scene editor for [PBRT v4](https://pbrt.org/) scenes. Open a `.pbrt` file, look at it in a
real-time viewport, edit objects, lights and materials, animate them, and render still images or
image sequences with [pbrt-r4](https://crates.io/crates/pbrt-r4).

> pbrt-ui is an independent, unofficial project, not affiliated with or endorsed by the authors of
> pbrt and *Physically Based Rendering: From Theory to Implementation*. It edits PBRT v4 scenes and
> uses pbrt-r4 for physically based rendering.

![A bathroom scene: Lit preview on the left, the finished pbrt-r4 render on the right](docs/screenshots/editor.png)

The screenshots show the Contemporary Bathroom scene from
[pbrt-v4-scenes](https://github.com/mmp/pbrt-v4-scenes). The model is by Mareck, via
[Blend Swap](https://www.blendswap.com/blend/13303), and is in the public domain (CC0).

- **Viewer and projects.** A `.pbrt` file opens as a read-only Viewer. Save it as a project
  folder to edit it. Your source files are never overwritten.
- **Unity-style editor.** It has a Hierarchy (scene graph), a Scene viewport, an Inspector
  (transform, shape, light, material and medium parameters), Contents (the project's assets)
  and a Render panel. Panels can be docked, split and combined.
- **Preview and render.** The viewport shows Solid, Normal, Wireframe and Lit previews, and on
  a GPU with Vulkan or Metal ray query a Path Trace of the scene's light and materials,
  denoised and refined over time. Render Scene and Render View run pbrt-r4 in the background,
  with live intermediate images.
- **glTF and VRM.** Import `.gltf`, `.glb` and VRM 1.0 models, with their materials, skins,
  morph targets and animations. VRM models keep MToon shading, expressions, spring bones and
  constraints (baked into a track), and VRMA motions play on them.
- **Animation.** Place clips on a Timeline, play them live, and record ◆ keys for position,
  rotation, scale, camera fov and whether a node is active.
- **Image sequences.** Render a frame range to EXR or PNG with pbrt-r4 (CPU or GPU, with motion
  blur), or quickly to PNG with the Lit or Path Trace renderer.
- **Undo and redo** cover every edit, import, move, rename and delete.
- **Export** the project back to a `.pbrt` scene, in a folder with every file it needs. A mesh
  that is placed many times is written once and instanced.
- **Automation.** A command-line tool (`pbrt-ui-ctl`) and an MCP server (`pbrt-ui-mcp`) control
  the running app, so scripts and AI agents can edit and render too.

## Install

pbrt-ui runs on Linux, macOS (Apple Silicon) and Windows 10 1803+ / 11. The release folder holds
these programs:

| Program | What it is |
|---|---|
| `pbrt-ui` | The editor |
| `pbrt-r4` | The renderer, when the release bundles it |
| `pbrt-ui-host` | The same core without a window |
| `pbrt-ui-ctl` | The command-line tool |
| `pbrt-ui-mcp` | The MCP server |
| `pbrt-ui-capture` | The preview helper |

Keep the programs together in one folder.

On macOS the release is a disk image (`.dmg`). Open it and drag `pbrt-ui.app` to Applications.
The programs are inside the app, in `pbrt-ui.app/Contents/MacOS`. Run the command-line tool and
the MCP server from there, for example `/Applications/pbrt-ui.app/Contents/MacOS/pbrt-ui-ctl`.

The macOS app is not signed with an Apple Developer ID yet, so macOS blocks its first launch.
To open it, double-click it, close the warning, then open System Settings → Privacy & Security
and click **Open Anyway** next to pbrt-ui. macOS remembers the choice.

To build the release folder yourself, install [Rust](https://rustup.rs/) and the platform
requirements below. Then run this in this repository:

```sh
cargo xtask dist --bundle-r4 /path/to/output
```

On macOS the folder holds `pbrt-ui.app` with the programs inside it. Run
`cargo xtask dmg /path/to/output /path/to/pbrt-ui.dmg` to pack it into a disk image.

`--bundle-r4` also builds pbrt-r4 and puts it beside `pbrt-ui`, with its license. To use a
pbrt-r4 you already have instead, pass its path:
`cargo xtask dist /path/to/output /path/to/pbrt-r4`.

Platform requirements:

- **Linux:** a Vulkan driver, plus these packages to build:

  ```sh
  sudo apt install libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev \
    libx11-xcb-dev libegl1-mesa-dev libgl1-mesa-dev libvulkan-dev libasound2-dev \
    libfontconfig-dev pkg-config
  ```

- **macOS:** the Xcode Command Line Tools (`xcode-select --install`).
- **Windows:** Visual Studio 2022 17.10 or later, with "Desktop development with C++" and the
  "C++ ATL" component.

### Linux application menu

The Linux release folder includes `install-desktop-entry.sh`. It adds pbrt-ui, with its icon,
to your application menu (for your user only):

```sh
./install-desktop-entry.sh              # add the menu entry
./install-desktop-entry.sh --uninstall  # remove it
```

The entry points at the folder, so run the script again if you move the folder. A folder path
that contains `%` is not supported.

## Getting started

```sh
pbrt-ui                         # start with no document
pbrt-ui --scene scene.pbrt      # open a PBRT scene as a Viewer
pbrt-ui --project my-project    # open a project folder
```

pbrt-ui finds a `pbrt-r4` placed beside it. To use a different renderer, pass
`--renderer-path /absolute/path/to/pbrt-r4`.

1. **Open something.** File > Open PBRT Scene… opens a `.pbrt` file as a read-only Viewer.
   File > New Project… creates a project with a camera, a floor and an environment light.
2. **Make it editable.** Save a Viewer (Ctrl+S) and pick an empty folder. It becomes a project.
3. **Edit.** Add objects from the Create menu, select them in the Hierarchy or the viewport, and
   change them in the Inspector. Drag rows in the Hierarchy to re-parent them.
4. **Render.** Render Scene uses the scene's camera. Render View uses the viewport's camera. Both
   have the resolution of the scene's Film. The Render panel shows the image as it builds up.
5. **Share.** File > Export as PBRT… writes a new folder with `scene.pbrt` and every file it
   refers to, ready for any PBRT v4 renderer.

The [`tests/fixtures`](tests/fixtures) folder has small scenes to try, such as
`render-preview.pbrt`.

### Projects

A project is a folder:

- `Assets/` holds scenes, materials, textures, meshes and images, each with a `.meta` file.
- `Library/` holds caches and temporary files that pbrt-ui can rebuild.

A project can hold several scenes. Open another with File > Open Scene, and close one without
losing your edits with File > Close Scene. Images, PLY meshes, SPD spectra and measured `.bsdf`
files are imported with Import Resource… in the Contents panel. Rename… in Contents changes an
item's label and its file together.

![Contents showing the scene's materials as preview spheres](docs/screenshots/contents.png)

### glTF and VRM

Drop a `.gltf`, `.glb` or `.vrm` file on the window, or use Import Resource… in Contents. The
model becomes an object in Contents; drag it into the Scene or the Hierarchy to place it. To add a
`.vrma` motion, select the VRM model in the Hierarchy first, then drop or import the file; it
becomes an animation clip for that model. From a script:
`pbrt-ui-ctl project import-gltf model.vrm`.

![The HALO-07 VRM model dancing a VRMA clip on the Timeline, in the Lit preview and a Lit render, with its VRM metadata in the Inspector](docs/screenshots/gltf-vrm-lit.png)

VRM spring bones and constraints are not computed during playback. Use **Bake Secondary
Motion** in the VRM Inspector: it simulates them over the timeline and writes their motion into
a track, which the preview and every render then follow.

### Animation

1. Create a Timeline in Contents and open it (Window > Layout > Animation gives it room).
2. Drop a clip, or a Hierarchy node, on the Timeline to make a track.
3. Press Play. Playback runs in real time and skips frames it cannot keep up with.
4. Select a node, move the playhead and press ◆ Key to record its transform. The ◆ next to the
   Inspector's Active checkbox keys whether the node is shown. Right-click a clip and choose
   Hold Last Value to keep its last value to the end.
5. Right-click a camera in the Hierarchy and choose Follow Camera to preview through it.
6. Render > Render Sequence (EXR or PNG)… renders a frame range into a folder.

### Materials and textures

Contents shows each material as a small preview sphere. To see how it is built, select a
material and click the edit icon in the Inspector header. The Material Editor then shows its
textures and sub-materials as a node graph:

- drag a node's header to move it;
- drag the background to pan, and use the wheel to zoom;
- use Frame All to fit the graph in the panel.

In a project you can change values and connections in the graph. In a Viewer it is read-only.

![The Material Editor showing a floor material with an image texture for color and a scaled image for bump](docs/screenshots/material-editor.png)

The Inspector edits the same values as a list. Normal maps and measured `.bsdf` files are picked
there from the project's assets.

The Window menu also opens these editors:

- **Texture Editor** for textures;
- **Image Viewer** for images;
- **Mesh Viewer** for meshes;
- **Array Editor** for long parameter arrays such as mesh vertices;
- **Spectrum Data Editor** for spectra.

## Editor controls

On macOS, use Cmd instead of Ctrl.

| Action | Keys |
|---|---|
| Open project / Open PBRT scene | Ctrl+O / Ctrl+Shift+O |
| Save / Save As | Ctrl+S / Ctrl+Shift+S |
| Export as PBRT | Ctrl+E |
| Reload a Viewer's source | Ctrl+R |
| Close / Quit | Ctrl+W / Ctrl+Q |
| Undo / Redo | Ctrl+Z / Ctrl+Shift+Z or Ctrl+Y |
| New group | Ctrl+Shift+N |
| Duplicate / Delete (Hierarchy, Scene) | Ctrl+D / Delete |
| Rename (Hierarchy) | F2 |
| Render scene camera / Render view / Cancel render | Ctrl+Enter / Ctrl+Shift+Enter / Ctrl+. |
| Align Camera to View | Ctrl+Shift+F |
| Align View to Selected | — |
| Pivot / Center | Z |

In the Scene viewport:

| Action | Input |
|---|---|
| Fly | Right drag + W/A/S/D, Q/E (Shift: faster) |
| Orbit / Pan / Zoom | Right drag (about the object under the cursor) / Middle drag / Wheel |
| Orbit / Pan without a middle button | Alt+left drag / Shift+right drag |
| Pan on macOS / Linux / Windows | Option+Command+left drag / Alt+Ctrl+left drag |
| Pinch zoom | Trackpad pinch |
| Select | Click an object |
| Frame selection (keeps the view direction) / Frame all | F / Shift+F |
| Move / Rotate / Scale / No tool | W / E / R / Q |
| Switch local and world gizmo | X |
| Cancel a drag | Esc |

Choose View > Align View to Scene Camera to restore the camera from the scene. The `project view`
command also moves the open desktop viewport when it sets a camera.

Window lists every panel and brings back closed ones. Window > Layout arranges the panels for a
job: Default restores the default layout, Animation gives the Timeline room for about six tracks,
and Render widens the Render panel. Every preset keeps the panels in the same places;
`pbrt-ui-ctl reset-layout --preset animation` does the same from outside. The layout is saved in `layout.json` in the config folder:

- `$XDG_CONFIG_HOME/pbrt-ui` or `~/.config/pbrt-ui` on Linux;
- `~/Library/Application Support/pbrt-ui` on macOS;
- `%APPDATA%\pbrt-ui` on Windows.

## Rendering

The renderer always runs as a separate program, so a render never blocks editing. The Scene
Inspector's Render Settings choose the camera Render Scene uses. The scene's Sampler and
Integrator set samples per pixel and maximum depth by default; the Render panel can override
samples per pixel for renders started in pbrt-ui. Leave Samples blank to use the scene Sampler,
and Threads blank to use all cores. These settings are kept across restarts.

The list in the Render panel chooses what Render Scene, Render View and Render Sequence use:
**pbrt-r4:cpu**, **pbrt-r4:gpu**, **pbrt-ui:lit** or **pbrt-ui:path**. Lit is the GPU preview shading, at full resolution, in
seconds. Path Trace follows the scene's light on a GPU with ray query and removes the noise;
Samples sets its paths per pixel (64 when blank), and the panel shows the picture so far. Supersample (1 to 4)
renders Lit images larger and scales them down for smoother edges. pbrt-r4 stays the renderer
for the final, physically based image.

The Render panel shows intermediate images while the renderer works. Parts it has not reached
yet show a grey checker. The panel shows the result tone-mapped. The full-range EXR is kept, and
you can export it. Editing the scene marks the shown result as out of date.

A render takes only the materials and textures the scene uses, so an unfinished one elsewhere in
the project does not stop it. If a render fails, the Render panel and the Console show the
renderer's own error.

## Automation

When pbrt-ui starts, it prints the path of its control socket. `pbrt-ui-ctl` and `pbrt-ui-mcp`
connect to that path and work on the same project the window shows:

```sh
pbrt-ui-ctl --endpoint /path/to/control.sock project nodes --view scene_graph
pbrt-ui-ctl --endpoint /path/to/control.sock project render --wait
```

`pbrt-ui-host` runs the same core without a window, for scripts and servers.

See [Control from scripts and agents](docs/control.md) for the commands, the MCP setup and how
the control socket works.

## Limitations

- **Preview.** The preview is approximate and does not reproduce every material. Lit shows alpha as
  a hard cutout, and displacement is not shown. The final image always comes from the renderer.
- **Path Trace.** It needs a GPU with ray tracing support, and its first start compiles shaders,
  which can take tens of seconds. It does not draw bump maps, pbrt-r4's toon material, or media
  such as fog and smoke.
- **Shapes shown in the preview:**
  - triangle meshes, PLY files and Loop subdivision surfaces;
  - bilinear patches, curves, NURBS and height fields;
  - spheres, cylinders, disks, cones, paraboloids and hyperboloids;
  - object instances.
- **Size limits.** A project has no limit on its size or its number of objects beyond the memory
  of the computer. An imported PBRT scene is limited to 256 MiB of text in all, and a mesh or image
  shown in the preview to 512 MiB. Past 512 MiB of geometry, meshes are shown as boxes or left out.
  Past 1 GiB of images, Lit shows them at a lower resolution.
- **Vertex colors.** glTF vertex colors are kept in the project, but not drawn or rendered: PBRT has
  no vertex colors.
- **VRM.** Only VRM 1.0 is supported, not VRM 0.x. Spring bones and constraints move only after
  they are baked; bake again after changing the motion.
- **Parameters.** The Inspector shows the parameters a scene declares. It does not fill in every
  renderer default.
- **Platforms.** Linux and macOS are tested in daily use. On Windows the build and the test
  suites are checked, but the GUI has not been tried by hand yet.

## More documentation

- [Control from scripts and agents](docs/control.md): CLI, MCP and the control socket.
- [Project folder](docs/project-folder.md): what is in a project folder, and where temporary
  files go.
- [PBRT import and export](docs/pbrt-interchange.md): how scenes map onto projects.
- [Architecture](docs/architecture.md): processes, threads, revisions and snapshots.
- [Development](docs/development.md): building, testing, the workspace layout and packaging.
- [Project format](docs/project-format.md): the file format versions.

## License

pbrt-ui is licensed under the [Apache License, Version 2.0](LICENSE).

Some data and code come from [pbrt-v4](https://github.com/mmp/pbrt-v4) and
[pbrt-r4](https://github.com/ototoi/pbrt-r4), both also Apache-2.0: measured spectra, the noise
functions and the scene parameter tables. Path Trace removes noise with the trained weights of
[Intel Open Image Denoise](https://github.com/RenderKit/oidn) (Apache-2.0), which are built into the
programs, and a method from [oidn-webgpu](https://github.com/pissang/oidn-webgpu) (MIT).
[NOTICE](NOTICE) lists them all, with the screenshot credits.

A release folder built with `--bundle-r4` also contains pbrt-r4, under its own license in
`LICENSE-pbrt-r4`.
