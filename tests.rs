use super::*;
use crate::model::{Kind, Mesh};
use anyhow::{ensure, Result};

fn run(p: &mut Project, name: &str, args: Value) -> Result<String> {
    commands::call(p, &command(name, args))
}

#[test]
fn new_primitives_and_rectangular_cut_are_closed() -> Result<()> {
    let mut p = Project::default();
    for (name, args, size) in [
        (
            "create_cone",
            json!({"r1":10,"r2":3,"h":12}),
            [20., 20., 12.],
        ),
        (
            "create_tube",
            json!({"r_out":10,"r_in":4,"h":12}),
            [20., 20., 12.],
        ),
        (
            "create_wedge",
            json!({"w":20,"d":15,"h":10}),
            [20., 15., 10.],
        ),
    ] {
        run(&mut p, name, args)?;
        let mesh = &p.parts.last().unwrap().mesh;
        assert_eq!(mesh.size(), size);
        assert_eq!(mesh.topology(), (0, 0, 0, 0));
    }
    run(&mut p, "create_box", json!({"w":30,"d":20,"h":10}))?;
    run(
        &mut p,
        "cut_pocket",
        json!({"id":4,"point":[15,10,10],"inward":[0,0,-1],"width":8,"height":4,"depth":3}),
    )?;
    let mesh = &p.part(4)?.mesh;
    assert_eq!(mesh.topology(), (0, 0, 0, 0));
    assert!((geometry::solid(mesh)?.volume() - (6000. - 8. * 4. * 3.)).abs() < 0.01);
    Ok(())
}

#[test]
fn hole_drilled_after_resize_keeps_size_when_rebuilt() -> Result<()> {
    let mut p = Project::default();
    run(&mut p, "create_box", json!({"w":20,"d":20,"h":10}))?;
    run(
        &mut p,
        "resize_part",
        json!({"id":1,"w":40,"proportional":false}),
    )?;
    assert_eq!(p.part(1)?.mesh.size(), [40., 20., 10.]);
    run(
        &mut p,
        "drill",
        json!({"id":1,"point":[20,10,10],"inward":[0,0,-1],"diameter":5}),
    )?;
    let before = geometry::solid(&p.part(1)?.mesh)?.volume();
    assert!((8000. - before - std::f64::consts::PI * 2.5 * 2.5 * 10.).abs() < 0.5);
    run(&mut p, "edit_hole", json!({"id":1,"index":0,"diameter":5}))?;
    assert!((geometry::solid(&p.part(1)?.mesh)?.volume() - before).abs() < 0.01);
    run(&mut p, "rotate_part", json!({"id":1,"axis":2,"degrees":90}))?;
    assert_eq!(p.part(1)?.mesh.size(), [20., 40., 10.]);
    assert!((geometry::solid(&p.part(1)?.mesh)?.volume() - before).abs() < 0.01);
    Ok(())
}

#[test]
fn floor_target_and_axis_moves_keep_the_model_above_grid() -> Result<()> {
    let mut p = Project::default();
    run(&mut p, "create_box", json!({"w":20,"d":10,"h":8}))?;
    run(&mut p, "set_position", json!({"id":1,"x":5,"y":6,"z":12}))?;
    run(&mut p, "drop_to_bed", json!({"id":1}))?;
    assert_eq!(p.part(1)?.pos, [5., 6., 0.]);
    run(&mut p, "move_part", json!({"id":1,"dz":-25}))?;
    assert_eq!(p.part(1)?.pos, [5., 6., 0.]);
    run(&mut p, "set_bed_target", json!({"point":[25,35,0]}))?;
    run(&mut p, "place_at_target", json!({"id":1}))?;
    assert_eq!(p.part(1)?.pos, [15., 30., 0.]);
    assert_eq!(p.inspect()["bed_target"], json!([25., 35., 0.]));
    Ok(())
}

#[test]
fn camera_stops_at_grid_and_reset_restores_default_view() -> Result<()> {
    let mut p = Project::default();
    run(&mut p, "create_box", json!({"w":20,"d":10,"h":8}))?;
    let mut camera = Camera::default();
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(700., 500.));
    let yaw = camera.yaw;
    camera.orbit(egui::vec2(15., 500.));
    assert!(camera.yaw > yaw);
    assert_eq!(camera.pitch, 0.);
    camera.pan(rect, egui::vec2(20., -1000.));
    assert!(camera.center[2] >= 0.);
    camera.reset(&p);
    assert_eq!(camera.center, [10., 5., 4.]);
    assert_eq!(camera.pitch, Camera::default().pitch);
    let handles = scene::handles(&camera, rect, p.part(1)?, [0.; 3]);
    assert_eq!(handles.len(), 6);
    for handle in handles {
        assert!(handle.pixels_per_mm.length_sq() > 0.);
    }
    Ok(())
}

#[test]
fn assembly_import_hide_move_and_export() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut doc = Project::default();
    run(
        &mut doc,
        "make_enclosure",
        json!({"w":80,"d":50,"h":25,"wall":2,"gap":0.25}),
    )?;
    let mut parts: Vec<_> = doc
        .parts
        .iter()
        .map(|part| (part.name.clone(), commands::world_mesh(part), part.color))
        .collect();
    parts[1].2 = Some([17, 120, 230]);
    export3mf::write_3mf(&parts, &temp.path().join("source.3mf"))?;
    let source = temp.path().join("source.3mf");
    let original = std::fs::read(&source)?;
    let mut project = Project::default();
    run(&mut project, "import", json!({"path":source}))?;
    assert_eq!(project.parts.len(), 2);
    assert_eq!(project.part(2)?.color, Some([17, 120, 230]));
    run(&mut project, "set_visible", json!({"id":1,"visible":false}))?;
    run(&mut project, "select_part", json!({"ids":[2]}))?;
    run(&mut project, "move_part", json!({"id":2,"dx":10}))?;
    let path = temp.path().join("Крышка.stl");
    run(&mut project, "export", json!({"ids":[2],"path":path}))?;
    let outer = Mesh::read_stl(&path)?;
    assert_eq!(outer.topology(), (0, 0, 0, 0));
    assert_eq!(outer.bounds().0, [100., 0., 0.]);
    assert!(run(&mut project, "export", json!({"ids":[2],"path":source})).is_err());
    assert_eq!(std::fs::read(source)?, original);
    Ok(())
}

#[test]
fn face_hole_preview_atomic_undo_redo() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let input = temp.path().join("import.stl");
    let mut cube = Mesh::default();
    cube.add_box([0.; 3], [20., 20., 10.], false, false);
    cube.write_stl("box", &input)?;
    let mut editor = App::new();
    run(&mut editor.project, "import", json!({"path":input}))?;
    run(
        &mut editor.project,
        "select_face",
        json!({"id":1,"triangle":2,"point":[10,10,10]}),
    )?;
    let original = geometry::solid(&editor.project.part(1)?.mesh)?.volume();
    let steps = [command("drill", json!({"id":1,"diameter":5}))];
    let preview = worker::preview(
        editor.project.clone(),
        &steps,
        &temp.path().join("progress.txt"),
    )?;
    let result = preview.project.part(1)?;
    assert_eq!(result.mesh.topology(), (0, 0, 0, 0));
    let volume = geometry::solid(&result.mesh)?.volume();
    assert!((original - volume - std::f64::consts::PI * 2.5 * 2.5 * 10.).abs() < 0.5);
    assert_eq!(editor.project.part(1)?.mesh.tris.len(), 12);
    editor.review = Some(Review {
        preview,
        plan: None,
    });
    editor.accept();
    assert_eq!(editor.history.len(), 1);
    assert_eq!(editor.project.part(1)?.holes[0].diameter, 5.);
    editor.undo();
    assert!(editor.project.part(1)?.holes.is_empty());
    editor.redo();
    assert_eq!(editor.project.part(1)?.holes[0].diameter, 5.);
    run(
        &mut editor.project,
        "edit_hole",
        json!({"id":1,"index":0,"diameter":4,"depth":3}),
    )?;
    let blind = geometry::solid(&editor.project.part(1)?.mesh)?.volume();
    assert!((original - blind - std::f64::consts::PI * 2. * 2. * 3.).abs() < 0.15);
    Ok(())
}

#[test]
fn parametric_enclosure_rebuild_and_project_roundtrip() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut p = Project::default();
    run(
        &mut p,
        "make_enclosure",
        json!({"w":80,"d":50,"h":25,"wall":2}),
    )?;
    assert_eq!(p.parts[0].mesh.topology(), (0, 0, 0, 0));
    assert_eq!(p.parts[1].mesh.topology(), (0, 0, 0, 0));
    let initial = p.parts[0].mesh.size();
    let lid_volume = geometry::solid(&p.parts[1].mesh)?.volume();
    run(&mut p, "set_wall", json!({"id":1,"wall":3}))?;
    assert_eq!(p.parts[0].mesh.size(), initial);
    assert!(geometry::solid(&p.parts[1].mesh)?.volume() < lid_volume);
    run(&mut p, "set_position", json!({"id":2,"x":90,"y":3,"z":1}))?;
    let project_path = temp.path().join("test.thod3d");
    project_file::save(&project_path, &p)?;
    project_file::save(&project_path, &p)?;
    let mut reopened = project_file::load(&project_path)?;
    assert_eq!(reopened.inspect(), p.inspect());
    assert!(matches!(
        reopened.part(1)?.kind,
        Kind::Body { wall: 3., .. }
    ));
    assert_eq!(reopened.part(2)?.pos, [90., 3., 1.]);
    assert_eq!(reopened.parts[0].group, reopened.parts[1].group);
    run(
        &mut reopened,
        "export",
        json!({"ids":[1,2],"path":temp.path(),"format":"3mf","separate":true}),
    )?;
    assert!(temp.path().join("1-Корпус.3mf").is_file());
    assert!(temp.path().join("2-Крышка.3mf").is_file());
    Ok(())
}

#[test]
fn boolean_cut_and_failed_command_preserve_geometry() -> Result<()> {
    let mut p = Project::default();
    run(&mut p, "create_box", json!({"w":10,"d":10,"h":10}))?;
    let original = p.inspect();
    assert!(run(
        &mut p,
        "cut_by_plane",
        json!({"id":1,"normal":[0,0,1],"offset":30})
    )
    .is_err());
    assert_eq!(p.inspect(), original);
    run(
        &mut p,
        "cut_by_plane",
        json!({"id":1,"normal":[0,0,1],"offset":5}),
    )?;
    assert_eq!(p.parts.len(), 2);
    assert_eq!(p.parts[0].mesh.size(), [10., 10., 5.]);
    assert_eq!(p.parts[1].mesh.size(), [10., 10., 5.]);
    run(&mut p, "merge_bodies", json!({"id":1,"tool":2}))?;
    assert_eq!(p.parts.len(), 1);
    assert_eq!(p.parts[0].mesh.size(), [10., 10., 10.]);
    let original = p.inspect();
    for spec in commands::registry() {
        assert!(
            run(&mut p, spec.name, json!({"unknown":true})).is_err(),
            "{}",
            spec.name
        );
        assert_eq!(p.inspect(), original, "{}", spec.name);
    }
    Ok(())
}

#[test]
fn obj_groups_ascii_stl_and_shells() -> Result<()> {
    let t = tempfile::tempdir()?;
    let obj = t.path().join("group.obj");
    std::fs::write(
        &obj,
        "o A\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\ng B\nv 1 2 3\nv 1 3 3\nv 2 2 3\nf 4 5 6\n",
    )?;
    let mut p = Project::default();
    run(&mut p, "import", json!({"path":obj,"scale":10}))?;
    assert_eq!(p.parts.len(), 2);
    assert_eq!(p.parts[1].mesh.bounds().0, [10., 20., 30.]);
    assert_eq!(p.parts[0].group, p.parts[1].group);
    let stl = t.path().join("tiny.stl");
    std::fs::write(
        &stl,
        "solid a\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendsolid a\n",
    )?;
    assert_eq!(Mesh::read_stl(&stl)?.tris.len(), 1);
    let mut m = Mesh::default();
    m.add_box([0.; 3], [1.; 3], false, false);
    m.add_box([3.; 3], [4.; 3], false, false);
    assert_eq!(geometry::shells(&m).len(), 2);
    Ok(())
}

#[test]
#[ignore = "requires a GGUF and bundled llama.cpp; run explicitly"]
fn local_model_plans_enclosure_wall_and_hole() -> Result<()> {
    let model = PathBuf::from(std::env::var_os("THOD3D_TEST_GGUF").unwrap());
    let temp = tempfile::tempdir()?;
    let progress = temp.path().join("progress.txt");
    let infer = |p: &Project, prompt: &str| -> Result<Project> {
        let plan = ai::plan(&model, p, prompt, &progress)?;
        println!("{prompt}\n{}", serde_json::to_string(&plan)?);
        ensure!(!plan.commands.is_empty(), "Модель не предложила команды");
        Ok(worker::preview(p.clone(), &plan.commands, &progress)?.project)
    };
    let p = infer(
        &Project::default(),
        "Создай коробку 80 × 50 × 25 мм со стенками 2 мм и отдельной крышкой.",
    )?;
    assert_eq!(p.parts.len(), 2);
    assert_eq!(p.part(1)?.mesh.size(), [80., 50., 25.]);
    let p = infer(
        &p,
        "Измени толщину стенок корпуса на 3 мм, сохрани наружные размеры.",
    )?;
    assert!(matches!(p.part(1)?.kind, Kind::Body { wall: 3., .. }));
    assert_eq!(p.part(1)?.mesh.size(), [80., 50., 25.]);
    let mut cube = Mesh::default();
    cube.add_box([0.; 3], [20., 20., 10.], false, false);
    let input = temp.path().join("import.stl");
    cube.write_stl("box", &input)?;
    let mut p = Project::default();
    run(&mut p, "import", json!({"path":input}))?;
    run(
        &mut p,
        "select_face",
        json!({"id":1,"triangle":2,"point":[10,10,10]}),
    )?;
    let p = infer(&p, "Сделай сквозное отверстие диаметром 5 мм здесь.")?;
    assert_eq!(p.part(1)?.holes[0].diameter, 5.);
    assert_eq!(p.part(1)?.holes[0].point, [10., 10., 10.]);
    let mut p = p;
    run(&mut p, "set_bed_target", json!({"point":[35,45,0]}))?;
    let p = infer(&p, "Создай здесь бокс 20 × 10 × 8 мм.")?;
    assert_eq!(p.part(2)?.mesh.size(), [20., 10., 8.]);
    assert_eq!(p.part(2)?.pos, [25., 40., 0.]);
    Ok(())
}
