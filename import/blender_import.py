import os
import sys

import addon_utils
import bpy
from mathutils import Vector


source, target = sys.argv[sys.argv.index("--") + 1:]
extension = os.path.splitext(source)[1].lower().lstrip(".")

OPERATORS = {
    "abc": ("wm.alembic_import",),
    "dae": ("wm.collada_import",),
    "bvh": ("import_anim.bvh",),
    "svg": ("import_curve.svg",),
    "x3d": ("import_scene.x3d",),
    "wrl": ("import_scene.x3d",),
    "3ds": ("import_scene.max3ds", "import_scene.autodesk_3ds"),
    "dxf": ("import_scene.dxf",),
    "ifc": ("bim.load_project",),
}
ADDONS = {
    "svg": "io_curve_svg",
    "x3d": "io_scene_x3d",
    "wrl": "io_scene_x3d",
    "3ds": "io_scene_3ds",
    "dxf": "io_import_dxf",
}


def operator(name):
    family, member = name.split(".")
    op = getattr(getattr(bpy.ops, family), member)
    try:
        properties = op.get_rna_type().properties
    except (KeyError, RuntimeError):
        return None
    return op if properties.get("filepath") is not None else None


def find_importer():
    addon = ADDONS.get(extension)
    if addon:
        for module in addon_utils.modules():
            name = module.__name__
            if name.split(".")[-1] == addon:
                addon_utils.enable(name, default_set=False)
                break
    for name in OPERATORS.get(extension, ()):
        op = operator(name)
        if op is not None:
            return op
    # Explicit file imports may use an installed Blender extension.
    for family in dir(bpy.ops):
        if not (family.startswith("import_") or family in ("wm", "bim")):
            continue
        for name in dir(getattr(bpy.ops, family)):
            if family in ("wm", "bim") and "import" not in name:
                continue
            op = operator(f"{family}.{name}")
            if op is None:
                continue
            filter_glob = op.get_rna_type().properties.get("filter_glob")
            if filter_glob and f"*.{extension}" in filter_glob.default.lower().split(";"):
                return op
    raise RuntimeError(f"Для .{extension} в установленном Blender нет подходящего импортёра.")


def visible_bones(armature):
    verts, faces, weights = [], [], []
    for bone in armature.data.bones:
        a, b = bone.head_local, bone.tail_local
        direction = b - a
        if direction.length < 1e-6:
            continue
        axis = direction.normalized()
        u = axis.cross(Vector((0, 0, 1)))
        if u.length < 0.1:
            u = axis.cross(Vector((0, 1, 0)))
        u = u.normalized() * direction.length * 0.075
        v = axis.cross(u)
        middle = a.lerp(b, 0.22)
        k = len(verts)
        verts.extend([a, middle + u, middle + v, middle - u, middle - v, b])
        for i in range(4):
            j, n = k + 1 + i, k + 1 + (i + 1) % 4
            faces.extend([(k, n, j), (k + 5, j, n)])
        weights.append((bone.name, list(range(k, k + 6))))
    mesh = bpy.data.meshes.new("Bones")
    mesh.from_pydata(verts, [], faces)
    mesh.update()
    obj = bpy.data.objects.new("Bones", mesh)
    bpy.context.collection.objects.link(obj)
    obj.parent = armature
    modifier = obj.modifiers.new("Skeleton", "ARMATURE")
    modifier.object = armature
    for name, indices in weights:
        obj.vertex_groups.new(name=name).add(indices, 1.0, "REPLACE")


def convert():
    if extension == "blend":
        bpy.ops.wm.open_mainfile(filepath=source, load_ui=False, use_scripts=False)
    else:
        bpy.ops.object.select_all(action="SELECT")
        bpy.ops.object.delete(use_global=False)
        result = find_importer()(filepath=source)
        if "FINISHED" not in result:
            raise RuntimeError("Импортёр Blender не завершил работу.")
    scene = bpy.context.scene
    if extension == "bvh":
        for obj in list(scene.objects):
            if obj.type == "ARMATURE":
                visible_bones(obj)
    if extension == "svg":
        for obj in scene.objects:
            if obj.type == "CURVE":
                obj.data.dimensions = "2D"
                obj.data.fill_mode = "BOTH"
                if not any(spline.use_cyclic_u for spline in obj.data.splines):
                    obj.data.bevel_depth = max(max(obj.dimensions) * 0.004, 0.00005)
    if not any(obj.type in {"MESH", "CURVE", "SURFACE", "FONT", "META"} for obj in scene.objects):
        raise RuntimeError("Сцена не содержит геометрии, которую можно перенести в Thod3D.")
    bpy.ops.export_scene.gltf(
        filepath=target,
        export_format="GLB",
        use_active_scene=True,
        export_cameras=False,
        export_lights=False,
        export_animations=True,
        export_apply=False,
    )


try:
    convert()
except Exception as error:
    print(f"THOD3D: {error}", file=sys.stderr, flush=True)
    raise
