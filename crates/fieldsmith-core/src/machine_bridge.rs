//! Bridge from the doc-side `MachineSpec` (`.fsm machine …`) to the reduced-order machine engine
//! (`fieldsmith_solve::machine`). The doc crate is a leaf and cannot depend on solve, so the plant /
//! tool / cutting / thermal specs travel as JSON strings (or a preset id) and are resolved here.
//! This is the single dispatch that makes the Machine Twin reachable from `.fsm` documents in both
//! the CLI and the browser (gate 1), mirroring the `DeclarativeCoupledSystem` bridge pattern.

use fieldsmith_doc::model::MachineSpec;
pub use fieldsmith_solve::machine::CompensationResult;
use fieldsmith_solve::machine::{
    compensate, duet_6061_finish_cutting, duet_6061_surfacing_cutting, duet_6061_surfacing_tool,
    duet_home_made, duet_home_made_calibrated, Cutting, MachinePlant, ThermalState, ToolModel,
};

/// Resolve the machine plant: inline `plant` JSON overrides the preset id.
pub fn resolve_plant(spec: &MachineSpec) -> Result<MachinePlant, String> {
    if let Some(json) = &spec.plant_json {
        return serde_json::from_str(json).map_err(|e| format!("invalid machine plant JSON: {e}"));
    }
    match spec.preset.as_str() {
        "duet_home_made" | "duet" => Ok(duet_home_made()),
        "duet_home_made_300x320" | "duet_calibrated" | "duet_6061_surfacing" | "duet_6061_finish" => {
            Ok(duet_home_made_calibrated())
        }
        other => Err(format!(
            "unknown machine preset '{other}' (expected duet_home_made or duet_6061_surfacing, or supply plant=<json>)"
        )),
    }
}

fn resolve_tool(spec: &MachineSpec) -> Result<ToolModel, String> {
    match &spec.tool_json {
        Some(json) => {
            serde_json::from_str(json).map_err(|e| format!("invalid machine tool JSON: {e}"))
        }
        None if matches!(
            spec.preset.as_str(),
            "duet_6061_surfacing" | "duet_6061_finish"
        ) =>
        {
            Ok(duet_6061_surfacing_tool())
        }
        None => Ok(ToolModel::default()),
    }
}

fn resolve_cutting(spec: &MachineSpec) -> Result<Cutting, String> {
    match &spec.cutting_json {
        Some(json) => {
            serde_json::from_str(json).map_err(|e| format!("invalid machine cutting JSON: {e}"))
        }
        None if spec.preset == "duet_6061_surfacing" => Ok(duet_6061_surfacing_cutting()),
        None if spec.preset == "duet_6061_finish" => Ok(duet_6061_finish_cutting()),
        None => Ok(Cutting::default()),
    }
}

/// Resolve the toolpath: inline `gcode_inline` text wins; else read `gcode` path (native/CLI only —
/// the browser has no filesystem and must supply inline text).
fn resolve_gcode(spec: &MachineSpec) -> Result<String, String> {
    if let Some(text) = &spec.gcode_text {
        return Ok(text.clone());
    }
    if let Some(path) = &spec.gcode_path {
        return std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read machine toolpath '{path}': {e}"));
    }
    Err("machine block needs gcode=\"path\" or gcode_inline=\"text\"".to_string())
}

fn resolve_thermal(spec: &MachineSpec) -> Result<Option<ThermalState>, String> {
    match &spec.thermal_json {
        Some(json) => serde_json::from_str(json)
            .map(Some)
            .map_err(|e| format!("invalid machine thermal JSON: {e}")),
        None => Ok(None),
    }
}

/// Solve the machine twin for a `.fsm machine` spec: compliance map + modes + per-point deflection
/// field + pre-compensated G-code + residual stats. Analytical (no FEM mesh, no memory cap needed).
pub fn solve_machine(spec: &MachineSpec) -> Result<CompensationResult, String> {
    let plant = resolve_plant(spec)?;
    let tool = resolve_tool(spec)?;
    let cutting = resolve_cutting(spec)?;
    let gcode = resolve_gcode(spec)?;
    let thermal = resolve_thermal(spec)?;
    Ok(compensate(
        &plant,
        &tool,
        &cutting,
        &gcode,
        spec.model_error_frac,
        spec.map_n,
        spec.map_n,
        thermal.as_ref(),
    ))
}
