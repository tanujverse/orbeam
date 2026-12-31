"""Renders our own pictures of the two HomePod shapes. Usage: python speakers.py OUT SIZE SAMPLES [mini|full] [white|dark]
Two layers each: `base` in studio light, and `lit` with only coloured light, which the app adds in time with the music."""
import bpy, sys, math
import numpy as np
from mathutils import Vector
from bpy_extras.object_utils import world_to_camera_view as view

out, size, samples = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
kinds, tone = (sys.argv[4:5] or ["mini"]), (sys.argv[5:6] or ["white"])[0]
# Millimetres: radius, half height, shape of the curve, threads around, size of the glass top
MODELS = {"mini": dict(R=48.95, H=42.15, reach=48.8, p=2.3, q=2.15, n=100, pitch=3.0, glass=0.93),
          "full": dict(R=71.0, H=84.0, reach=87.4, p=5.0, q=2.6, n=132, pitch=3.3, glass=0.90),
          "ball": dict(R=50.0, H=49.6, reach=50.0, p=2.0, q=2.0, n=44, pitch=7.0, glass=0.9)}  # for the icon

def material(name, colour, rough, **more):
    m = bpy.data.materials.new(name); m.use_nodes = True
    b = m.node_tree.nodes["Principled BSDF"]
    b.inputs["Base Color"].default_value = (*colour, 1); b.inputs["Roughness"].default_value = rough
    for k, v in more.items(): b.inputs[k.replace("_", " ")].default_value = v
    return m, b

def surface(rows, cols, x, y, z, name):
    """A closed-around grid mesh from coordinate arrays of shape (rows, cols)."""
    v = np.stack([x, y, z], -1).reshape(-1, 3)
    i = np.arange(rows - 1)[:, None] * cols + np.arange(cols)[None]
    j = np.arange(rows - 1)[:, None] * cols + (np.arange(cols)[None] + 1) % cols
    f = np.stack([i, j, j + cols, i + cols], -1).reshape(-1, 4)
    m = bpy.data.meshes.new(name)
    m.vertices.add(len(v)); m.vertices.foreach_set("co", v.ravel().astype("f4"))
    m.loops.add(f.size); m.loops.foreach_set("vertex_index", f.ravel().astype("i4"))
    m.polygons.add(len(f)); m.polygons.foreach_set("loop_start", np.arange(0, f.size, 4, dtype="i4"))
    m.update(); m.validate(); m.shade_smooth()
    o = bpy.data.objects.new(name, m); bpy.context.scene.collection.objects.link(o)
    return o, m

def build(k):
    m = MODELS[k]
    zs = np.linspace(-m["H"], m["H"], 4000)
    rs = m["R"] * (1 - np.abs(zs / m["reach"]) ** m["p"]) ** (1 / m["q"])
    arc = np.concatenate([[0], np.cumsum(np.hypot(np.diff(zs), np.diff(rs)))])
    rows, cols = int(arc[-1] / 0.2), m["n"] * 12
    s = np.linspace(0, arc[-1], rows)
    z, r = np.interp(s, arc, zs), np.interp(s, arc, rs)
    a = np.arange(cols) / cols * 2 * math.pi
    u, v = np.meshgrid(a / (2 * math.pi) * m["n"], s / m["pitch"])
    # Two families of threads crossing on the diagonal, with holes between them.
    w = lambda t: np.exp(-(np.sin(math.pi * t) / 0.42) ** 2)
    one, two = w(u + v), w(u - v)
    knit = np.maximum(one, two) + 0.25 * one * two
    edge = np.clip(np.minimum(s, arc[-1] - s) / 2.5, 0, 1)[:, None]  # the weave sinks into the rim
    d = (knit - 1) * 1.15 * edge
    dz, dr = np.gradient(z), np.gradient(r); L = np.hypot(dz, dr)
    nr, nz = (dz / L)[:, None], (-dr / L)[:, None]
    rr = r[:, None] + d * nr
    o, me = surface(rows, cols, rr * np.cos(a), rr * np.sin(a), z[:, None] + d * nz, "cover")
    col = me.color_attributes.new("knit", "FLOAT_COLOR", "POINT")
    h = np.clip(knit * edge + (1 - edge), 0, 1).ravel()
    col.data.foreach_set("color", np.stack([h, h, h, np.ones_like(h)], -1).ravel().astype("f4"))
    white = tone == "white"
    mat, b = material("cover", (.8, .8, .8), .85, Sheen_Weight=.35, Sheen_Roughness=.4)
    t = mat.node_tree
    at = t.nodes.new("ShaderNodeVertexColor"); at.layer_name = "knit"
    ramp = t.nodes.new("ShaderNodeValToRGB")
    lo, hi = ((.20, .195, .20), (.86, .85, .84)) if white else ((.004, .004, .005), (.05, .051, .058))
    ramp.color_ramp.elements[0].position, ramp.color_ramp.elements[1].position = .12, .85
    ramp.color_ramp.elements[0].color, ramp.color_ramp.elements[1].color = (*lo, 1), (*hi, 1)
    t.links.new(at.outputs["Color"], ramp.inputs[0]); t.links.new(ramp.outputs[0], b.inputs["Base Color"])
    me.materials.append(mat)
    # The top: a rim, then slightly domed glass
    top, g = r[-1], r[-1] * m["glass"]
    prof = [(top + .3, m["H"] - 1.2), (top + .2, m["H"] - .1), (top - .7, m["H"] + .35), (g + .3, m["H"] + .2), (g, m["H"] - .5)]
    P = np.array(prof); aa = np.arange(360) / 360 * 2 * math.pi
    ring, rm = surface(len(P), 360, P[:, :1] * np.cos(aa), P[:, :1] * np.sin(aa), np.repeat(P[:, 1:], 360, 1), "rim")
    rm.materials.append(material("rim", (.72, .71, .70) if white else (.02, .02, .023), .35)[0])
    k2 = np.linspace(1, 0.001, 40)[:, None]
    glass, gm = surface(40, 360, g * k2 * np.cos(aa), g * k2 * np.sin(aa), np.repeat(m["H"] - .5 + .9 * (1 - k2 ** 2), 360, 1), "glass")
    gm.materials.append(material("glass", (.075, .073, .08) if white else (.012, .012, .015), .22, Coat_Weight=1.0, Coat_Roughness=.05)[0])
    # Minus on the left, plus on the right
    mark = material("mark", (.75, .74, .73), .5)[0]
    for x, sizes in [(-.62, [(1, .16)]), (.62, [(1, .16), (.16, 1)])]:
        for w, h in sizes:
            bpy.ops.mesh.primitive_cube_add(size=1, location=(x * g, 0, m["H"] - .5 + .9 * (1 - x * x) + .05), scale=(w * g * .16, h * g * .16, .1))
            bpy.context.object.data.materials.append(mark)
    return m, g

def lamp(name, pos, aim, w, h, power, colour):
    l = bpy.data.lights.new(name, "AREA"); l.shape = "RECTANGLE"; l.size, l.size_y, l.energy, l.color = w, h, power, colour
    o = bpy.data.objects.new(name, l); o.location = pos
    o.rotation_euler = (Vector(aim) - Vector(pos)).to_track_quat("-Z", "Y").to_euler()
    bpy.context.scene.collection.objects.link(o)

for kind in kinds:
    for layer in ["base", "lit"]:
        bpy.ops.wm.read_factory_settings(use_empty=True)
        sc = bpy.context.scene
        m, g = build(kind)
        R = m["R"]
        cam = bpy.data.objects.new("cam", bpy.data.cameras.new("cam")); sc.collection.objects.link(cam); sc.camera = cam
        cam.data.lens = 110; cam.data.clip_end = 1e5
        tall = 2 * m["H"] * 1.0 + g * .6
        span = max(2 * R, tall) * 1.10
        up = math.radians(0 if kind == "ball" else 21)
        dist = span * 110 / 36
        cam.location = (0, -dist * math.cos(up), dist * math.sin(up))
        cam.rotation_euler = (Vector((0, 0, 0)) - cam.location).to_track_quat("-Z", "Y").to_euler()
        e = R * R * (1 if tone == "white" else 1.5 if layer == "base" else 3)  # black cloth needs more light to be seen
        if layer == "base":
            lamp("key", (-3.2 * R, -3.4 * R, 4.2 * R), (0, 0, 0), 3 * R, 3 * R, 380 * e, (1, .985, .96))
            lamp("fill", (4 * R, -4 * R, 1 * R), (0, 0, 0), 4 * R, 4 * R, 75 * e, (.85, .9, 1))
            lamp("back", (2.2 * R, 3.2 * R, 3.4 * R), (0, 0, .3 * R), 3 * R, 1.2 * R, 150 * e, (1, .97, .94))
            lamp("mirror", (-.4 * R, 4.5 * R, 2.6 * R), (0, 0, R), 5 * R, 1.6 * R, 14 * e, (1, 1, 1))  # shines in the glass
        else:
            lamp("left", (-3.4 * R, 1.5 * R, .5 * R), (0, 0, 0), 1.6 * R, 4 * R, 90 * e, (1, .42, .06))
            lamp("right", (3.4 * R, 1.5 * R, .2 * R), (0, 0, 0), 1.6 * R, 4 * R, 90 * e, (1, .03, .16))
            lamp("above", (0, 1.4 * R, 4.0 * R), (0, 0, R), 3 * R, 1.5 * R, 28 * e, (1, .12, .06))
        w = bpy.data.worlds.new("w"); sc.world = w; w.use_nodes = True
        w.node_tree.nodes["Background"].inputs[1].default_value = 0.0
        sc.render.engine = "CYCLES"; sc.cycles.samples = samples; sc.cycles.use_denoising = True; sc.cycles.max_bounces = 5
        sc.render.film_transparent = True; sc.render.resolution_x = sc.render.resolution_y = size
        sc.view_settings.view_transform = "Standard"
        sc.render.image_settings.file_format = "PNG"; sc.render.image_settings.color_mode = "RGBA"
        sc.render.filepath = f"{out}/{kind}-{tone}-{layer}.png"
        bpy.context.view_layer.update()
        if layer == "base":
            c, x, y = (view(sc, cam, Vector(p)) for p in [(0, 0, m["H"]), (g, 0, m["H"]), (0, -g, m["H"])])
            print(f"GLASS {kind} centre {c.x:.4f} {1 - c.y:.4f} half-width {x.x - c.x:.4f} half-height {c.y - y.y:.4f}")
        bpy.ops.render.render(write_still=True)
