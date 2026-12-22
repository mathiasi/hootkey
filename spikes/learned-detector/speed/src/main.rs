// SPDX-License-Identifier: GPL-3.0-or-later
//! `student-speed --ort DLL --nets DIR --cpu N [--rounds N]`: one tile
//! through each network, in ONNX Runtime and in RTen, on one logical
//! processor. Timed is all a tile needs: its BGRA pixels to numbers, the
//! network, and the peaks. The candidates take turns, so that what else the
//! computer does hits them alike.

use std::collections::BTreeMap;
use std::hint::black_box;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::TensorRef;
use rten::{Model, ModelOptions, NodeId, RunOptions, ThreadPool};
use rten_tensor::prelude::*;
use rten_tensor::{NdTensorView, Tensor};
use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessAffinityMask};
use windows::Win32::System::WindowsProgramming::QueryProcessCycleTime;

const SIDE: usize = 256;
const CELLS: usize = 64;
/// Runs of one candidate in a row. The first of them finds cold caches, as a
/// single tile in the background does.
const IN_A_ROW: usize = 3;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

enum Net {
    Ort(Session),
    Rten {
        model: Model,
        input: NodeId,
        outputs: Vec<NodeId>,
        pool: Arc<ThreadPool>,
    },
}

impl Net {
    fn ort(env: &Environment, file: &Path) -> Res<Self> {
        let s = Session::builder(env)
            .map_err(|e| e.to_string())?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|e| e.to_string())?
            .with_intra_threads(1)
            .map_err(|e| e.to_string())?
            .with_inter_threads(1)
            .map_err(|e| e.to_string())?
            .commit_from_file(file)
            .map_err(|e| e.to_string())?;
        Ok(Net::Ort(s))
    }

    fn rten(file: &Path) -> Res<Self> {
        let model = ModelOptions::with_all_ops()
            .prepack_weights(true)
            .load(std::fs::read(file)?)?;
        let input = *model.input_ids().first().ok_or("no input")?;
        let outputs = model.output_ids().to_vec();
        Ok(Net::Rten {
            model,
            input,
            outputs,
            pool: Arc::new(ThreadPool::with_num_threads(1)),
        })
    }

    /// Calls `with` on the heat and the size map.
    fn run<R>(&mut self, data: &[f32], with: impl FnOnce(&[f32], &[f32]) -> R) -> Res<R> {
        match self {
            Net::Ort(s) => {
                let shape = vec![1i64, 3, SIDE as i64, SIDE as i64];
                let t = TensorRef::from_array_view((shape, data)).map_err(|e| e.to_string())?;
                let o = s
                    .run(ort::inputs!["tile" => t])
                    .map_err(|e| e.to_string())?;
                let h = o["heat"]
                    .try_extract_tensor::<f32>()
                    .map_err(|e| e.to_string())?;
                let z = o["size"]
                    .try_extract_tensor::<f32>()
                    .map_err(|e| e.to_string())?;
                Ok(with(h.1, z.1))
            }
            Net::Rten {
                model,
                input,
                outputs,
                pool,
            } => {
                let v = NdTensorView::from_data([1, 3, SIDE, SIDE], data);
                let mut opts = RunOptions::default();
                opts.thread_pool = Some(pool.clone());
                let mut o = model.run(vec![(*input, v.into())], outputs, Some(opts))?;
                let z: Tensor<f32> = o.pop().ok_or("no size")?.try_into()?;
                let h: Tensor<f32> = o.pop().ok_or("no heat")?.try_into()?;
                Ok(with(&h.to_vec(), &z.to_vec()))
            }
        }
    }
}

/// Something like a user interface: flat boxes on a flat ground.
fn tile(seed: u64) -> Vec<u8> {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = |n: usize| {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        (s >> 24) as usize % n
    };
    let mut px = vec![next(256) as u8; SIDE * SIDE * 4];
    for _ in 0..40 {
        let (x, y, w, h) = (next(SIDE), next(SIDE), 4 + next(60), 4 + next(24));
        let c = [next(256) as u8, next(256) as u8, next(256) as u8, 255];
        for row in y..(y + h).min(SIDE) {
            for col in x..(x + w).min(SIDE) {
                px[(row * SIDE + col) * 4..][..4].copy_from_slice(&c);
            }
        }
    }
    px
}

fn numbers(bgra: &[u8], out: &mut [f32]) {
    let (r, rest) = out.split_at_mut(SIDE * SIDE);
    let (g, b) = rest.split_at_mut(SIDE * SIDE);
    for (((p, r), g), b) in bgra.chunks_exact(4).zip(r).zip(g).zip(b) {
        *b = f32::from(p[0]) / 255.0;
        *g = f32::from(p[1]) / 255.0;
        *r = f32::from(p[2]) / 255.0;
    }
}

/// Cells that are at least 0.5 and the highest of their nine, with their size.
fn peaks(heat: &[f32], size: &[f32]) -> Vec<(usize, usize, f32, f32, f32)> {
    let mut v = Vec::new();
    for y in 0..CELLS {
        for x in 0..CELLS {
            let h = heat[y * CELLS + x];
            if h < 0.5 {
                continue;
            }
            let top = (y.saturating_sub(1)..(y + 2).min(CELLS)).all(|j| {
                heat[j * CELLS + x.saturating_sub(1)..j * CELLS + (x + 2).min(CELLS)]
                    .iter()
                    .all(|&o| o <= h)
            });
            if top {
                let k = y * CELLS + x;
                v.push((x, y, h, size[k], size[CELLS * CELLS + k]));
            }
        }
    }
    v
}

fn cycles() -> u64 {
    let mut c = 0;
    // SAFETY: the pseudo-handle needs no closing; writes one u64.
    let _ = unsafe { QueryProcessCycleTime(GetCurrentProcess(), &mut c) };
    c
}

/// Cycles a second of a busy thread here.
fn hz() -> f64 {
    (0..3)
        .map(|_| {
            let (c, t) = (cycles(), Instant::now());
            while t.elapsed() < Duration::from_millis(150) {
                std::hint::spin_loop();
            }
            (cycles() - c) as f64 / t.elapsed().as_secs_f64()
        })
        .fold(0.0, f64::max)
}

fn at(v: &mut [f64], q: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    v[((q * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1]
}

fn main() -> Res<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opt = |k: &str| {
        args.iter()
            .position(|a| a == k)
            .and_then(|i| args.get(i + 1))
    };
    let nets = Path::new(opt("--nets").ok_or("--nets DIR")?);
    let cpu: u32 = opt("--cpu").ok_or("--cpu N")?.parse()?;
    let rounds: usize = opt("--rounds").map_or(Ok(100), |v| v.parse())?;
    // SAFETY: this process's pseudo-handle and a mask of one processor.
    unsafe { SetProcessAffinityMask(GetCurrentProcess(), 1usize << cpu)? };
    let env = ort::init_from(opt("--ort").ok_or("--ort DLL")?)
        .map_err(|e| e.to_string())?
        .with_name("student-speed")
        .with_telemetry(false)
        .build()
        .map_err(|e| e.to_string())?;

    let mut all: Vec<(String, Net)> = Vec::new();
    for net in ["a", "b", "c", "d"] {
        for kind in ["float", "qdq", "int"] {
            let f = nets.join(format!("{net}-{kind}.onnx"));
            all.push((format!("{net} {kind:5} ort "), Net::ort(&env, &f)?));
            all.push((format!("{net} {kind:5} rten"), Net::rten(&f)?));
        }
    }
    let tiles: Vec<Vec<u8>> = (1..=8).map(tile).collect();
    let mut data = vec![0f32; 3 * SIDE * SIDE];

    // Both runtimes have to give the same map for the same file.
    numbers(&tiles[0], &mut data);
    for pair in all.chunks_mut(2) {
        let [(name, a), (_, b)] = pair else { continue };
        let x = a.run(&data, |h, _| h.to_vec())?;
        let y = b.run(&data, |h, _| h.to_vec())?;
        let off = x
            .iter()
            .zip(&y)
            .map(|(x, y)| (x - y).abs())
            .fold(0f32, f32::max);
        println!(
            "{} heat differs by at most {off:.4} between the runtimes",
            &name[..7]
        );
    }

    let hz = hz();
    let mut took: BTreeMap<String, (Vec<f64>, Vec<f64>)> = BTreeMap::new();
    for round in 0..rounds + 5 {
        for (name, net) in &mut all {
            for k in 0..IN_A_ROW {
                let px = &tiles[(round * IN_A_ROW + k) % tiles.len()];
                let (t, c) = (Instant::now(), cycles());
                numbers(px, &mut data);
                let found = net.run(&data, peaks)?;
                let (c, t) = (cycles() - c, t.elapsed());
                black_box(found);
                if round >= 5 {
                    let e = took.entry(name.clone()).or_default();
                    e.0.push(t.as_secs_f64() * 1e3);
                    e.1.push(c as f64 / hz * 1e3);
                }
            }
        }
    }
    println!(
        "processor {cpu}, {:.2} GHz by its cycle counter, n = {}",
        hz / 1e9,
        rounds * IN_A_ROW
    );
    println!("net, format, runtime   p50 ms   p95 ms   p50 ms of CPU");
    for (name, (mut wall, mut cpu)) in took {
        println!(
            "{name:20} {:8.3} {:8.3} {:8.3}",
            at(&mut wall, 0.5),
            at(&mut wall, 0.95),
            at(&mut cpu, 0.5)
        );
    }
    Ok(())
}
