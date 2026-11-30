use super::*;
use crate::model::{Kind, Mesh};
use anyhow::{ensure, Result};

fn run(p: &mut Project, name: &str, args: Value) -> Result<String> {
    commands::call(p, &command(name, args))
}

#[test]
fn oval_preview_uses_selected_normal_and_leaves_ten_percent() -> Result<()> {
    let mut project = Project::default();
    run(&mut project, "create_box", json!({"w":20,"d":20,"h":5}))?;
    let top = project
        .part(1)?
        .mesh
        .tris
        .iter()
        .position(|tri| model::normal(tri)[2] > 0.99)
        .unwrap();
    run(
        &mut project,
        "select_face",
        json!({"id":1,"triangle":top,"point":[10,10,5]}),
    )?;
    let cmd = command(
        "cut_profile",
        json!({
            "id":1,"point":[11,10,5],"limit":{"remaining_percent":10},
            "cut":{"profile":{"shape":"ellipse","width":8,"height":4}}
        }),
    );
    let progress = tempfile::NamedTempFile::new()?;
    let preview = worker::preview(project.clone(), &[cmd.clone()], progress.path())?;
    let part = preview.project.part(1)?;
    assert_eq!(part.holes[0].depth, Some(4.5));
    assert_eq!(part.mesh.topology().0, 0);
    let mut floor = f32::INFINITY;
    intersection::RayIndex::new(part.mesh.clone()).hit([11., 10., 5.], [0., 0., -1.], &mut floor);
    assert!((floor - 4.5).abs() < 0.001);
    assert!(project.part(1)?.holes.is_empty());
    let mut conflict = cmd;
    conflict.args["depth"] = json!(3);
    assert!(commands::call(&mut project, &conflict).is_err());
    assert!(project.part(1)?.holes.is_empty());
    Ok(())
}

#[test]
fn oval_recess_respects_thinnest_material_under_profile() -> Result<()> {
    let mut project = Project::default();
    run(&mut project, "create_wedge", json!({"w":20,"d":20,"h":10}))?;
    run(
        &mut project,
        "cut_profile",
        json!({
            "id":1,"point":[8,10,0],"inward":[0,0,1],"limit":{"remaining_mm":0.5},
            "cut":{"profile":{"shape":"ellipse","width":8,"height":4}}
        }),
    )?;
    let part = project.part(1)?;
    let depth = part.holes[0].depth.unwrap();
    assert!((depth - 3.5).abs() < 0.001);
    assert_eq!(part.mesh.topology().0, 0);
    Ok(())
}

#[test]
fn live_cut_in_empty_space_is_ignored_and_recovers_after_moving_back() -> Result<()> {
    let mut project = Project::default();
    run(&mut project, "create_box", json!({"w":20,"d":20,"h":5}))?;
    let temp = tempfile::tempdir()?;
    let progress = temp.path().join("progress.txt");
    let call = |point, limit| {
        command(
            "cut_profile",
            json!({
                "id":1,"point":point,"inward":[0,0,-1],"limit":limit,
                "cut":{"profile":{"shape":"ellipse","width":8,"height":4}}
            }),
        )
    };
    for limit in [Value::Null, json!({"remaining_percent":10})] {
        let miss = call([125, 10, 5], limit.clone());
        assert!(
            worker::live_preview(project.clone(), std::slice::from_ref(&miss), &progress)?
                .is_none()
        );
        let err = worker::preview(project.clone(), &[miss], &progress)
            .err()
            .unwrap();
        assert!(err.is::<geometry::MissedCut>());
        let hit = call([10, 10, 5], limit);
        let result = worker::live_preview(project.clone(), &[hit], &progress)?.unwrap();
        assert!(result.edited);
        assert_eq!(result.project.part(1)?.holes.len(), 1);
    }
    let invalid = call([10, 10, 5], json!({"remaining_mm":6}));
    assert!(worker::live_preview(project.clone(), &[invalid], &progress).is_err());
    assert!(project.part(1)?.holes.is_empty());
    Ok(())
}

#[test]
fn rotating_a_blind_cut_keeps_the_requested_residual_wall() -> Result<()> {
    let mut project = Project::default();
    run(&mut project, "create_box", json!({"w":30,"d":30,"h":10}))?;
    let inward = model::mat_vec(&model::axis_rotation(0, 30.), [0., 0., -1.]);
    run(
        &mut project,
        "cut_profile",
        json!({
            "id":1,"point":[15,15,10],"inward":inward,"surface_inward":[0,0,-1],
            "limit":{"remaining_mm":2},
            "cut":{"profile":{"shape":"ellipse","width":8,"height":4}}
        }),
    )?;
    let part = project.part(1)?;
    let depth = part.holes[0].depth.unwrap();
    assert!(
        (depth - (10. / inward[2].abs() - 2. - 2. * (30_f32.to_radians().tan()))).abs() < 0.002
    );
    let idx = intersection::RayIndex::new(part.mesh.clone());
    let mut floor = f32::INFINITY;
    idx.hit_after([15., 15., 10.], inward, 0.0001, &mut floor);
    assert!((floor - depth).abs() < 0.001);
    assert_eq!(part.mesh.topology().0, 0);
    Ok(())
}

#[test]
fn generated_print_supports_are_closed_and_respect_contact_gaps() -> Result<()> {
    let mut project = Project::default();
    run(
        &mut project,
        "create_box",
        json!({"w":14,"d":14,"h":7,"name":"Верх"}),
    )?;
    run(
        &mut project,
        "set_position",
        json!({"id":1,"x":0,"y":0,"z":12}),
    )?;
    let options = |from_model| json!({"ids":[1],"overhang":50,"spacing":4,"radius":0.8,"gap":0.25,"from_model":from_model});
    let original = project.part(1)?.mesh.clone();
    run(&mut project, "generate_supports", options(false))?;
    let part = project.part(2)?;
    assert_eq!(part.support_for, vec![1]);
    assert_eq!(part.mesh.topology(), (0, 0, 0, 0));
    assert_eq!(part.mesh.bounds().0[2], 0.);
    assert!((part.mesh.bounds().1[2] - 11.75).abs() < 0.001);
    assert!(std::sync::Arc::ptr_eq(&original, &project.part(1)?.mesh));
    run(&mut project, "generate_supports", options(false))?;
    assert_eq!(project.parts.len(), 2);
    let mut stack = Project::default();
    run(&mut stack, "create_box", json!({"w":14,"d":14,"h":7}))?;
    run(
        &mut stack,
        "set_position",
        json!({"id":1,"x":0,"y":0,"z":12}),
    )?;
    run(&mut stack, "create_box", json!({"w":14,"d":14,"h":4}))?;
    assert!(run(&mut stack, "generate_supports", options(false)).is_err());
    run(&mut stack, "generate_supports", options(true))?;
    assert!((stack.part(3)?.mesh.bounds().0[2] - 4.25).abs() < 0.001);
    assert_eq!(stack.part(3)?.mesh.topology(), (0, 0, 0, 0));
    Ok(())
}

#[test]
fn support_sampling_reaches_small_overhangs_between_grid_points() -> Result<()> {
    let mut project = Project::default();
    let mut mesh = Mesh::default();
    mesh.add_box([0., 0., 9.], [1.2, 1.2, 10.], false, false);
    mesh.add_box([20., 0., 9.], [21.2, 1.2, 10.], false, false);
    let part = project.add("Два свеса", Kind::Imported, [0.; 3]);
    project.get(part)?.mesh = mesh.into();
    run(
        &mut project,
        "generate_supports",
        json!({
            "ids":[part],"overhang":50,"spacing":8,"radius":0.25,"gap":0.2,"from_model":false
        }),
    )?;
    let support = project.part(2)?;
    assert_eq!(geometry::shells(&support.mesh).len(), 2);
    assert_eq!(support.mesh.topology(), (0, 0, 0, 0));
    Ok(())
}

#[test]
fn scene_picker_respects_visibility_and_updates_after_replacing_a_mesh() -> Result<()> {
    let mut project = Project::default();
    run(&mut project, "create_box", json!({"w":20,"d":20,"h":5}))?;
    run(&mut project, "create_box", json!({"w":10,"d":10,"h":5}))?;
    run(
        &mut project,
        "set_position",
        json!({"id":2,"x":5,"y":5,"z":9}),
    )?;
    let camera = Camera {
        center: [10., 10., 0.],
        yaw: 0.,
        pitch: -std::f32::consts::FRAC_PI_2,
        distance: 60.,
        ortho: true,
    };
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(700., 500.));
    let mut picker = scene::Picker::default();
    let mut pick = |project: &Project| picker.pick(&camera, rect, rect.center(), project).unwrap();
    assert_eq!(pick(&project).id, 2);
    run(&mut project, "set_visible", json!({"id":2,"visible":false}))?;
    assert_eq!(pick(&project).id, 1);
    run(&mut project, "resize_part", json!({"id":1,"h":7}))?;
    assert!((pick(&project).point[2] - 7.).abs() < 0.001);
    Ok(())
}

#[test]
fn group_visibility_preserves_individual_visibility() -> Result<()> {
    let mut project = Project::default();
    run(&mut project, "create_box", json!({"w":10,"d":10,"h":10}))?;
    run(&mut project, "create_box", json!({"w":5,"d":5,"h":5}))?;
    run(&mut project, "group", json!({"name":"Группа","ids":[1,2]}))?;
    run(&mut project, "set_visible", json!({"id":2,"visible":false}))?;
    run(
        &mut project,
        "set_group_visible",
        json!({"id":3,"visible":false}),
    )?;
    assert!(project.parts.iter().all(|part| !project.is_visible(part)));
    run(
        &mut project,
        "set_group_visible",
        json!({"id":3,"visible":true}),
    )?;
    assert!(project.is_visible(project.part(1)?));
    assert!(!project.is_visible(project.part(2)?));
    Ok(())
}

#[test]
fn editing_a_linked_profile_updates_its_mirror_and_layer_visibility() -> Result<()> {
    let mut project = Project::default();
    run(&mut project, "create_box", json!({"w":40,"d":20,"h":5}))?;
    for (x, angle) in [(10, 15), (30, 165)] {
        run(
            &mut project,
            "cut_profile",
            json!({
                "id":1,"point":[x,10,5],"inward":[0,0,-1],"depth":2,
                "cut":{"angle":angle,"profile":{"shape":"ellipse","width":6,"height":4}}
            }),
        )?;
    }
    run(&mut project, "link_profile_cuts", json!({"id":1}))?;
    run(
        &mut project,
        "edit_profile_cut",
        json!({
            "id":1,"index":0,"depth":3,
            "cut":{"angle":35,"profile":{"shape":"ellipse","width":7,"height":4}}
        }),
    )?;
    let holes = &project.part(1)?.holes;
    assert_eq!(holes[1].profile.as_ref().unwrap().angle, 145.);
    assert_eq!(holes[1].depth, Some(3.));
    run(
        &mut project,
        "set_cut_layer",
        json!({"id":1,"index":1,"enabled":false}),
    )?;
    assert!(project.part(1)?.holes.iter().all(|hole| !hole.enabled));
    Ok(())
}

#[test]
fn batched_face_preview_applies_the_local_normal_for_each_face() -> Result<()> {
    let mut app = App::new();
    app.settings.cut_panel = true;
    run(
        &mut app.project,
        "create_box",
        json!({"w":30,"d":30,"h":15}),
    )?;
    let face_at = |outward, point| -> Result<commands::Face> {
        let triangle = app
            .project
            .part(1)?
            .mesh
            .tris
            .iter()
            .position(|tri| model::normal(tri) == outward)
            .unwrap();
        Ok(commands::Face {
            id: 1,
            triangle,
            point,
        })
    };
    let top = face_at([0., 0., 1.], [8., 8., 15.])?;
    let side = face_at([1., 0., 0.], [30., 21., 7.])?;
    app.start_hole();
    app.select_surface(top, false);
    app.select_surface(side, true);
    app.cut.depth = cut_tool::Depth::RemainingPercent;
    app.cut.shape = cut_tool::Shape::Ellipse;
    app.cut.width = 6.;
    app.cut.height = 4.;
    let calls = app.cut_calls()?;
    let progress = tempfile::NamedTempFile::new()?;
    let result = worker::preview(app.project.clone(), &calls, progress.path())?;
    let part = result.project.part(1)?;
    assert_eq!(part.holes.len(), 2);
    assert_eq!(part.holes[0].inward, [0., 0., -1.]);
    assert_eq!(part.holes[0].depth, Some(13.5));
    assert_eq!(part.holes[1].inward, [-1., 0., 0.]);
    assert_eq!(part.holes[1].depth, Some(27.));
    assert_eq!(part.mesh.topology().0, 0);
    assert!(app.project.part(1)?.holes.is_empty());
    Ok(())
}

#[test]
fn chamfer_and_round_only_remove_material_at_selected_box_edges() -> Result<()> {
    let mut project = Project::default();
    run(&mut project, "create_box", json!({"w":20,"d":18,"h":10}))?;
    let part = project.part(1)?;
    let top = part
        .mesh
        .tris
        .iter()
        .position(|tri| model::normal(tri)[2] > 0.99)
        .unwrap();
    let original = geometry::solid(&part.mesh)?.volume();
    let mut volumes = Vec::new();
    for rounded in [false, true] {
        let mut edited = project.clone();
        run(
            &mut edited,
            "finish_edges",
            json!({"id":1,"triangles":[top],"size":1,"rounded":rounded}),
        )?;
        let part = edited.part(1)?;
        assert_eq!(part.mesh.topology(), (0, 0, 0, 0));
        assert_eq!(part.mesh.size(), [20., 18., 10.]);
        volumes.push(geometry::solid(&part.mesh)?.volume());
    }
    assert!(volumes[0] < volumes[1] && volumes[1] < original);
    Ok(())
}

#[test]
fn assistant_asks_about_unclear_shape_and_extrudes_explicit_shape_on_mark() -> Result<()> {
    let mut project = Project::default();
    run(&mut project, "create_box", json!({"w":30,"d":30,"h":12}))?;
    run(
        &mut project,
        "set_position",
        json!({"id":1,"x":13,"y":9,"z":0}),
    )?;
    let triangle = project
        .part(1)?
        .mesh
        .tris
        .iter()
        .position(|tri| model::normal(tri)[0] > 0.99)
        .unwrap();
    run(
        &mut project,
        "select_face",
        json!({"id":1,"triangle":triangle,"point":[30,12,6]}),
    )?;
    let temp = tempfile::tempdir()?;
    let missing_model = temp.path().join("never-loaded.gguf");
    let progress = temp.path().join("progress.txt");
    let unclear = ai::plan(
        &missing_model,
        &project,
        "сделай тут наружу чтото типо машины",
        &progress,
    )?;
    assert!(unclear.commands.is_empty());
    assert!(unclear.message.contains("силуэта машины"));
    let relief = ai::plan(
        &missing_model,
        &project,
        "сделай тут наружу чтото типо машины\nУточнение: рельеф 12 × 7 × 2 мм",
        &progress,
    )?;
    assert_eq!(
        relief.commands[0].args["cut"]["profile"]["shape"],
        "polygon"
    );
    let explicit = ai::plan(
        &missing_model,
        &project,
        "Выдави тут наружу прямоугольный выступ 8 × 4 мм на 3 мм",
        &progress,
    )?;
    let outcome = worker::preview(project.clone(), &explicit.commands, &progress)?;
    assert_eq!(outcome.project.parts.len(), 1);
    let part = outcome.project.part(1)?;
    assert_eq!(part.holes[0].point, [30., 12., 6.]);
    assert_eq!(part.holes[0].inward, [-1., 0., 0.]);
    assert_eq!(part.mesh.size(), [33., 30., 12.]);
    assert_eq!(part.pos, [13., 9., 0.]);
    Ok(())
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
fn tilted_part_lays_on_its_largest_support_and_centers() -> Result<()> {
    let mut p = Project::default();
    run(&mut p, "create_box", json!({"w":20,"d":10,"h":8}))?;
    for (axis, degrees) in [31, -22, 14].into_iter().enumerate() {
        run(&mut p, "rotate_part", json!({"id":1,"axis":axis,"degrees":degrees}))?;
    }
    run(&mut p, "set_position", json!({"id":1,"x":54,"y":19,"z":12}))?;
    run(&mut p, "lay_flat_center", json!({"id":1}))?;
    let part = p.part(1)?;
    let (lo, hi) = part.mesh.bounds();
    for (axis, low) in lo.iter().enumerate().take(2) {
        assert!(((low + hi[axis]) * 0.5 + part.pos[axis]).abs() < 0.001);
    }
    assert!((lo[2] + part.pos[2]).abs() < 0.001);
    assert!((hi[2] - lo[2] - 8.).abs() < 0.001);
    Ok(())
}

#[test]
fn viewport_rotation_matches_preview_and_keeps_the_center() -> Result<()> {
    let mut p = Project::default();
    run(&mut p, "create_box", json!({"w":20,"d":10,"h":8}))?;
    run(&mut p, "set_position", json!({"id":1,"x":54,"y":19,"z":12}))?;
    let center = |part: &model::Part| {
        let (lo, hi) = part.mesh.bounds();
        (glam::Vec3::from(lo) + glam::Vec3::from(hi)) * 0.5 + glam::Vec3::from(part.pos)
    };
    let original = center(p.part(1)?);
    run(&mut p, "set_part_rotation", json!({"id":1,"x":32,"y":-20,"z":14}))?;
    for (actual, expected) in commands::part_angles(p.part(1)?).into_iter().zip([32., -20., 14.]) {
        assert!((actual - expected).abs() < 0.001);
    }
    assert!(center(p.part(1)?).distance(original) < 0.001);
    let preview = commands::rotation_preview(&p, 1, 2, 42.).unwrap();
    run(&mut p, "rotate_part", json!({"id":1,"axis":2,"degrees":42,"centered":true}))?;
    let committed = p.part(1)?;
    let expected = preview.part(1)?;
    assert!(center(committed).distance(original) < 0.001);
    let (lo, hi) = committed.mesh.bounds();
    let (expected_lo, expected_hi) = expected.mesh.bounds();
    assert!(glam::Vec3::from(lo).distance(expected_lo.into()) < 0.001);
    assert!(glam::Vec3::from(hi).distance(expected_hi.into()) < 0.001);
    Ok(())
}

#[test]
fn camera_crosses_horizon_and_reset_restores_default_view() -> Result<()> {
    let mut p = Project::default();
    run(&mut p, "create_box", json!({"w":20,"d":10,"h":8}))?;
    let mut camera = Camera::default();
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(700., 500.));
    let yaw = camera.yaw;
    camera.orbit(egui::vec2(15., -100.), false);
    assert!(camera.yaw > yaw);
    assert!(camera.pitch > 0.);
    camera.orbit(egui::vec2(0., -100.), true);
    assert!((camera.pitch - Camera::default().pitch).abs() < 1e-6);
    let anchor = camera.center;
    let drag = egui::vec2(20., -100.);
    camera.pan(rect, drag);
    assert!(
        camera
            .project(rect, anchor)
            .0
            .distance(rect.center() + drag)
            < 1e-3
    );
    for ortho in [false, true] {
        camera.ortho = ortho;
        let point = [15., 10., 0.];
        let screen = camera.project(rect, point).0;
        let picked = camera.bed_point(rect, screen).unwrap();
        assert!(scene::sub(picked, point)
            .iter()
            .all(|delta| delta.abs() < 1e-3));
    }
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
    export3mf::write_3mf(&parts, &temp.path().join("source.3mf"), commands::Units::Mm)?;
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
        show_before: false,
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
fn profile_cuts_survive_rebuild_and_mesh_roundtrips() -> Result<()> {
    let mut p = Project::default();
    run(&mut p, "create_box", json!({"w":100,"d":65,"h":35}))?;
    let temp = tempfile::tempdir()?;
    let input = temp.path().join("body.stl");
    run(&mut p, "export", json!({"path":input,"ids":[1]}))?;
    let mut p = Project::default();
    run(&mut p, "import", json!({"path":input}))?;
    let volume = |p: &Project| -> Result<f64> { Ok(geometry::solid(&p.part(1)?.mesh)?.volume()) };
    let original = volume(&p)?;
    let calls = [
        command(
            "cut_profile",
            json!({"id":1,"point":[25,20,35],"inward":[0,0,-1],"depth":null,
            "cut":{"profile":{"shape":"ellipse","width":8,"height":8},"angle":0}}),
        ),
        command(
            "cut_profile",
            json!({"id":1,"point":[60,35,35],"inward":[0,0,-1],"depth":3,
            "cut":{"profile":{"shape":"rectangle","width":10,"height":5,"radius":0},"angle":30}}),
        ),
    ];
    let result = worker::preview(p.clone(), &calls, &temp.path().join("progress.txt"))?;
    assert_eq!(volume(&p)?, original);
    let expected_removed =
        64. * 0.5 * 4_f64.powi(2) * (std::f64::consts::TAU / 64.).sin() * 35. + 150.;
    assert!((original - volume(&result.project)? - expected_removed).abs() < 0.1);
    assert_eq!(result.project.part(1)?.mesh.topology(), (0, 0, 0, 0));
    p = result.project;
    let project = temp.path().join("edited.thod3d");
    run(&mut p, "set_units", json!({"units":"cm"}))?;
    project_file::save(&project, &p)?;
    let mut p = project_file::load(&project)?;
    assert!(p.units == commands::Units::Cm);
    assert_eq!(p.part(1)?.holes.len(), 2);
    run(
        &mut p,
        "edit_profile_cut",
        json!({"id":1,"index":1,"depth":6,
        "cut":{"profile":{"shape":"rectangle","width":10,"height":5,"radius":0},"angle":30}}),
    )?;
    assert!((original - volume(&p)? - expected_removed - 150.).abs() < 0.1);
    for (format, unit, scale) in [("stl", "mm", 1.), ("obj", "inch", 25.4), ("3mf", "cm", 1.)] {
        let path = temp.path().join(format!("edited.{format}"));
        run(
            &mut p,
            "export",
            json!({"path":path,"ids":[1],"units":unit}),
        )?;
        let mut loaded = Project::default();
        run(&mut loaded, "import", json!({"path":path,"scale":scale}))?;
        let size = loaded.part(1)?.mesh.size();
        assert!(scene::sub(size, [100., 65., 35.])
            .iter()
            .all(|n| n.abs() < 0.001));
        assert!((volume(&loaded)? - volume(&p)?).abs() < 0.2);
    }
    Ok(())
}

#[test]
fn torus_and_prism_intersection_and_planar_cleanup() -> Result<()> {
    let mut p = Project::default();
    run(&mut p, "create_torus", json!({"major":18,"minor":4}))?;
    run(&mut p, "create_prism", json!({"r":12,"h":20,"sides":6}))?;
    for part in &p.parts {
        assert_eq!(part.mesh.topology(), (0, 0, 0, 0), "{}", part.name);
    }
    assert_eq!(p.part(1)?.mesh.size(), [44., 44., 8.]);
    assert_eq!(p.part(1)?.mesh.bounds().0[2], 0.);
    run(&mut p, "create_box", json!({"w":20,"d":20,"h":20}))?;
    run(&mut p, "create_box", json!({"w":20,"d":20,"h":20}))?;
    run(&mut p, "move_part", json!({"id":4,"dx":10}))?;
    run(&mut p, "intersect_bodies", json!({"id":3,"tool":4}))?;
    assert_eq!(p.part(3)?.mesh.size(), [10., 20., 20.]);
    run(
        &mut p,
        "trim_by_plane",
        json!({"id":3,"normal":[0,0,1],"offset":5,"keep_positive":false}),
    )?;
    assert_eq!(p.part(3)?.mesh.size(), [10., 20., 5.]);
    Ok(())
}

#[test]
fn surface_selection_and_layered_edits_preserve_the_source() -> Result<()> {
    let mut p = Project::default();
    run(&mut p, "create_box", json!({"w":100,"d":65,"h":35}))?;
    let box_mesh = p.part(1)?.mesh.clone();
    let top = box_mesh
        .tris
        .iter()
        .position(|tri| tri.iter().all(|v| v[2] == 35.))
        .unwrap();
    let patch = surface::patch(p.part(1)?, top).unwrap();
    assert_eq!(patch.triangles.len(), 2);
    assert_eq!(patch.center, [50., 32.5, 35.]);
    let temp = tempfile::tempdir()?;
    let cut = command(
        "cut_profile",
        json!({"id":1,"point":[50,32.5,35],"inward":[0,0,-1],"depth":3,
        "cut":{"profile":{"shape":"ellipse","width":8,"height":8},"angle":0}}),
    );
    let progress = temp.path().join("progress.txt");
    let cut_result = worker::preview(p.clone(), &[cut], &progress)?;
    assert!(std::sync::Arc::ptr_eq(&p.part(1)?.mesh, &box_mesh));
    assert!(p.part(1)?.holes.is_empty());
    p = cut_result.project;
    let cut_volume = geometry::solid(&p.part(1)?.mesh)?.volume();
    run(
        &mut p,
        "set_cut_layer",
        json!({"id":1,"index":0,"enabled":false}),
    )?;
    assert!((geometry::solid(&p.part(1)?.mesh)?.volume() - 227500.).abs() < 0.01);
    let document = temp.path().join("layers.thod3d");
    project_file::save(&document, &p)?;
    let mut p = project_file::load(&document)?;
    assert!(!p.part(1)?.holes[0].enabled);
    run(
        &mut p,
        "set_cut_layer",
        json!({"id":1,"index":0,"enabled":true}),
    )?;
    assert!((geometry::solid(&p.part(1)?.mesh)?.volume() - cut_volume).abs() < 0.01);
    let straight = surface::Knife {
        face: commands::Face {
            id: 1,
            triangle: top,
            point: patch.center,
        },
        center: patch.center,
        inward: [0., 0., -1.],
        depth: 6.,
        rotation: glam::Quat::IDENTITY,
        offset: [0.; 3],
        keep_positive: None,
    };
    for knife in [
        surface::Knife {
            rotation: glam::Quat::from_rotation_x(24_f32.to_radians())
                * glam::Quat::from_rotation_y(40_f32.to_radians()),
            ..straight
        },
        straight,
    ] {
        let call = knife.call(&p)?;
        let preview = worker::preview(p.clone(), &[call], &progress)?;
        assert!(p.part(1)?.visible);
        assert_eq!(p.parts.len(), 1);
        assert!(!preview.project.part(1)?.visible);
        assert!(preview.project.part(1)?.holes[0].enabled);
        assert_eq!(preview.project.parts.len(), 3);
        let mut total = 0.;
        for part in &preview.project.parts[1..] {
            assert!(part.visible);
            assert_eq!(part.mesh.topology(), (0, 0, 0, 0));
            total += geometry::solid(&part.mesh)?.volume();
        }
        assert!((total - cut_volume).abs() < 0.1);
    }
    Ok(())
}

#[test]
fn profile_pull_layers_reopen_and_plane_keeps_chosen_side() -> Result<()> {
    let mut p = Project::default();
    run(&mut p, "create_box", json!({"w":30,"d":30,"h":10}))?;
    let volume =
        |p: &Project, id| -> Result<f64> { Ok(geometry::solid(&p.part(id)?.mesh)?.volume()) };
    for (point, distance) in [([10, 10, 10], 5.), ([22, 22, 10], -2.)] {
        run(
            &mut p,
            "cut_profile",
            json!({"id":1,"point":point,"inward":[0,0,-1],"depth":null,
            "cut":{"angle":0,"profile":{"shape":"rectangle","width":4,"height":6,"radius":0},"pull":{"distance":distance}}}),
        )?;
    }
    assert!((volume(&p, 1)? - 9072.).abs() < 0.03);
    assert_eq!(p.part(1)?.mesh.topology(), (0, 0, 0, 0));
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("profile.thod3d");
    project_file::save(&path, &p)?;
    let mut opened = project_file::load(&path)?;
    run(
        &mut opened,
        "set_cut_layer",
        json!({"id":1,"index":0,"enabled":false}),
    )?;
    assert!((volume(&opened, 1)? - 8952.).abs() < 0.03);
    for (keep, expected) in [(true, 4572.), (false, 4500.)] {
        let mut split = p.clone();
        run(
            &mut split,
            "separate_face",
            json!({"id":1,"normal":[0,0,1],"offset":5,"keep_positive":keep}),
        )?;
        assert!(!split.part(1)?.visible);
        assert_eq!(split.parts.len(), 2);
        assert_eq!(split.part(2)?.mesh.topology(), (0, 0, 0, 0));
        assert!((volume(&split, 2)? - expected).abs() < 0.03);
    }
    let mut symmetric = Project::default();
    run(&mut symmetric, "create_box", json!({"w":30,"d":30,"h":10}))?;
    run(
        &mut symmetric,
        "cut_profile",
        json!({"id":1,"point":[15,15,10],"inward":[0,0,-1],
        "cut":{"profile":{"shape":"rectangle","width":10,"height":10,"radius":0},
        "pull":{"distance":8.,"symmetric":true,"taper":15.}}}),
    )?;
    assert!((9000. ..9400.).contains(&volume(&symmetric, 1)?));
    assert!((symmetric.part(1)?.mesh.bounds().1[2] - 14.).abs() < 0.001);
    Ok(())
}

#[test]
fn plane_cut_handles_an_open_mesh_and_rejects_a_plane_touching_its_edge() -> Result<()> {
    let mut project = Project::default();
    let id = project.add("Открытая поверхность", model::Kind::Imported, [0.; 3]);
    project.get(id)?.mesh = std::sync::Arc::new(model::Mesh {
        tris: vec![[[-1., 0., 0.], [1., 0., 0.], [1., 1., 0.]],
            [[-1., 0., 0.], [1., 1., 0.], [-1., 1., 0.]]],
    });
    assert!(run(&mut project, "separate_face",
        json!({"id":id,"normal":[1,0,0],"offset":1,"keep_positive":null})).is_err());
    assert!(project.part(id)?.visible);
    run(&mut project, "separate_face",
        json!({"id":id,"normal":[1,0,0],"offset":0,"keep_positive":null}))?;
    assert!(!project.part(id)?.visible);
    assert_eq!(project.parts.len(), 3);
    assert_eq!(project.part(id + 1)?.mesh.bounds().1[0], 0.);
    assert_eq!(project.part(id + 2)?.mesh.bounds().0[0], 0.);
    assert_eq!(project.part(id + 1)?.mesh.tris.len(), 3);
    assert_eq!(project.part(id + 2)?.mesh.tris.len(), 3);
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
    let top = p
        .part(1)?
        .mesh
        .tris
        .iter()
        .position(|tri| model::normal(tri)[2] > 0.99)
        .unwrap();
    run(
        &mut p,
        "select_face",
        json!({"id":1,"triangle":top,"point":[10,10,10]}),
    )?;
    let oval = infer(
        &p,
        "Сделай на выбранной грани овальное углубление 8 × 4 мм, оставив снизу 10% толщины материала.",
    )?;
    let hole = &oval.part(1)?.holes[0];
    assert!(matches!(
        hole.profile.as_ref().map(|cut| &cut.profile),
        Some(geometry::Profile::Ellipse {
            width: 8.,
            height: 4.
        })
    ));
    assert_eq!(hole.depth, Some(9.));
    let p = infer(&p, "Сделай сквозное отверстие диаметром 5 мм здесь.")?;
    assert_eq!(p.part(1)?.holes[0].diameter, 5.);
    assert_eq!(p.part(1)?.holes[0].point, [10., 10., 10.]);
    assert_eq!(p.part(1)?.holes[0].depth, None);
    let mut p = p;
    run(&mut p, "set_bed_target", json!({"point":[35,45,0]}))?;
    let p = infer(&p, "Создай здесь бокс 20 × 10 × 8 мм.")?;
    assert_eq!(p.part(2)?.mesh.size(), [20., 10., 8.]);
    assert_eq!(p.part(2)?.pos, [25., 40., 0.]);
    Ok(())
}

#[test]
fn object_gizmo_visibility_roundtrips_and_old_parts_default_to_visible() {
    let mut project = crate::commands::Project::default();
    let first = project.add("A", crate::model::Kind::Box { w: 1., d: 1., h: 1. }, [0.; 3]);
    let second = project.add("B", crate::model::Kind::Box { w: 1., d: 1., h: 1. }, [0.; 3]);
    project.get(first).unwrap().gizmos.hide_rotation = true;
    project.get(second).unwrap().gizmos.hide_arrows = true;
    let json = serde_json::to_string(&project).unwrap();
    let restored: crate::commands::Project = serde_json::from_str(&json).unwrap();
    let a = restored.part(first).unwrap().gizmos;
    let b = restored.part(second).unwrap().gizmos;
    assert!(a.hide_rotation && !a.hide_arrows);
    assert!(b.hide_arrows && !b.hide_rotation);

    let mut old = serde_json::to_value(&project).unwrap();
    old["parts"][0].as_object_mut().unwrap().remove("gizmos");
    let restored: crate::commands::Project = serde_json::from_value(old).unwrap();
    let a = restored.part(first).unwrap().gizmos;
    assert!(!a.hide_rotation && !a.hide_arrows);
}
