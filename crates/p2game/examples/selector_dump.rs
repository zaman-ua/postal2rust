//! Prints the canvas draw list of the script UI while the weapon selector is open (a digit key opens a group), to
//! see what the selector draws (materials, rectangles, styles, colours).
//!
//! `cargo run --release -p p2game --no-default-features --example selector_dump -- [map] [width] [height]`
use p2game::boot::Game;
use p2game::config::BootConfig;
use p2game::frontend::{FrameInput, Frontend};
use p2game::game_root;
use p2game::level::World;
use p2input::{Action, InputEvent, Key};
use std::sync::Arc;

fn frame(front: &mut Frontend, game: &mut Game, events: &[InputEvent], w: i32, h: i32) -> Vec<p2canvas::canvas::DrawItem> {
    front.frame(game, FrameInput { events, typed: &[], mouse: None, width: w, height: h, dt: 1.0 / 30.0 });
    p2canvas::natives::with_context(|ctx| std::mem::take(&mut ctx.canvas.items))
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let map = a.first().cloned().unwrap_or_else(|| "suburbs-3".into());
    let (w, h): (i32, i32) = (a.get(1).and_then(|s| s.parse().ok()).unwrap_or(800), a.get(2).and_then(|s| s.parse().ok()).unwrap_or(480));
    let root = game_root(None);
    let cfg = BootConfig::load(&root.join("System")).expect("ini");
    p2game::host::register_level_hook(p2game::physics::level_hook);
    let mut world = World::new(cfg).expect("vm");
    let path = world.files.path(&map).cloned().expect("map");
    let pkg = Arc::new(upkg::Package::open(&path).expect("open"));
    let level = world.load_level(pkg);
    let url = "?Game=GameTypes.GameSinglePlayer?SetDay=1";
    let mut game = Game::new(world, level, Some("GameTypes.GameSinglePlayer"));
    game.begin_play(url);
    game.drain_log(false);
    if let Some(n) = std::env::var("P2_BENCH_LOAD").ok().and_then(|s| s.parse::<i32>().ok()) {
        p2game::save::request_load(n);
        for l in p2game::save::process_requests(&mut game) {
            println!("load: {l}");
        }
        game.drain_log(false);
    }
    let mut front = Frontend::install(&mut game, &root, w, h, true);
    for _ in 0..300 {
        game.tick(1.0 / 30.0);
        frame(&mut front, &mut game, &[], w, h);
        game.world.vm.log.clear();
    }
    let base = frame(&mut front, &mut game, &[], w, h).len();
    println!("{w}x{h}: {base} items without the selector");
    let key = std::env::var("SEL_KEY").ok().and_then(|s| Key::from_name(&s)).unwrap_or(Key(b'3'));
    for f in 0..8 {
        game.tick(1.0 / 30.0);
        let ev: Vec<InputEvent> = match f {
            0 => vec![InputEvent { key, action: Action::Press, delta: 0.0 }],
            1 => vec![InputEvent { key, action: Action::Release, delta: 0.0 }],
            _ => vec![],
        };
        let items = frame(&mut front, &mut game, &ev, w, h);
        println!("frame {f}: {} items", items.len());
        if f == 5 {
            for it in &items {
                println!("  {:>7.1} {:>7.1} {:>7.1} {:>7.1}  uv {:.2},{:.2}-{:.2},{:.2}  style {} color {:?} z {:.1}  {}", it.x, it.y, it.w, it.h, it.u0, it.v0, it.u1, it.v1, it.style, it.color.0, it.z, it.material.name());
            }
        }
        game.world.vm.log.clear();
    }
}
