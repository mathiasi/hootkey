// SPDX-License-Identifier: GPL-3.0-or-later
//! ONNX Runtime through `ort`, loaded from Microsoft's onnxruntime.dll at
//! run time. One session per model, on the CPU, with one thread: M4's
//! "ONNX Runtime on the CPU, one session per model, one thread each". Each
//! run is timed on the wall and by the calling thread's cycles.

use std::path::Path;
use std::sync::OnceLock;

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::TensorRef;

use crate::cand::Timing;
use crate::cycles::{ms_between, now_us, thread_cycles};

static ENV: OnceLock<Environment> = OnceLock::new();
static HZ: OnceLock<f64> = OnceLock::new();

/// Loads the runtime from `dll`; `hz` turns thread cycles into ms.
pub fn init(dll: &Path, hz: f64) -> Result<(), String> {
    let env = ort::init_from(dll)
        .map_err(|e| format!("loading {}: {e}", dll.display()))?
        .with_name("headpose")
        .build()
        .map_err(|e| e.to_string())?;
    let _ = ENV.set(env);
    let _ = HZ.set(hz);
    Ok(())
}

pub struct Out {
    pub name: String,
    pub shape: Vec<i64>,
    pub data: Vec<f32>,
}

pub struct Net {
    pub name: &'static str,
    s: Session,
    input: String,
}

impl Net {
    pub fn load(file: &Path, name: &'static str) -> Result<Net, String> {
        let env = ENV.get().ok_or("ONNX Runtime not loaded")?;
        let e = |e: ort::Error<_>| format!("{name}: {e}");
        let s = Session::builder(env)
            .map_err(|e| format!("{name}: {e}"))?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(e)?
            .with_intra_threads(1)
            .map_err(e)?
            .with_inter_threads(1)
            .map_err(e)?
            .with_parallel_execution(false)
            .map_err(e)?
            .commit_from_file(file)
            .map_err(|err| format!("{name} ({}): {err}", file.display()))?;
        let input = s
            .inputs()
            .first()
            .ok_or_else(|| format!("{name}: no input"))?
            .name()
            .to_string();
        Ok(Net { name, s, input })
    }

    /// The model's inputs and outputs, for the log.
    pub fn describe(&self) -> String {
        let io = |v: &[ort::value::Outlet]| {
            v.iter()
                .map(|o| format!("{} {:?}", o.name(), o.dtype()))
                .collect::<Vec<_>>()
                .join("; ")
        };
        format!(
            "{}: in [{}] out [{}]",
            self.name,
            io(self.s.inputs()),
            io(self.s.outputs())
        )
    }

    /// Runs on one f32 input and copies every f32 output out.
    pub fn run(
        &mut self,
        shape: &[i64],
        data: &[f32],
        t: &mut Vec<Timing>,
    ) -> Result<Vec<Out>, String> {
        let name = self.name;
        let tensor = TensorRef::from_array_view((shape.to_vec(), data))
            .map_err(|e| format!("{name}: {e}"))?;
        let (w0, c0) = (now_us(), thread_cycles());
        let outs = self
            .s
            .run(ort::inputs![self.input.as_str() => tensor])
            .map_err(|e| format!("{name}: {e}"))?;
        let (w1, c1) = (now_us(), thread_cycles());
        let hz = HZ.get().copied().unwrap_or(1e9);
        t.push(Timing {
            model: name,
            ms: ms_between(w0, w1),
            cpu_ms: (c1 - c0) as f64 / hz * 1000.0,
        });
        let mut v = Vec::with_capacity(outs.len());
        for (k, val) in outs.iter() {
            let (shape, data) = val
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("{name} output {k}: {e}"))?;
            v.push(Out {
                name: k.to_string(),
                shape: shape.to_vec(),
                data: data.to_vec(),
            });
        }
        Ok(v)
    }
}

/// The output called `name`, else the one at `i`.
pub fn pick<'a>(outs: &'a [Out], name: &str, i: usize) -> Option<&'a Out> {
    outs.iter().find(|o| o.name == name).or_else(|| outs.get(i))
}
