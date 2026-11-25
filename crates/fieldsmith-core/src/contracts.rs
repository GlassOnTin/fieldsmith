//! Unified `@assert` / `assert` contract verification shared across CLI, REST API, MCP, and WASM.
//!
//! Eliminates duplicate evaluator logic between `fieldsmith-cli` and browser/MCP callers so
//! every `.fsm` document's engineering assertions produce identical pass/fail verdicts.

use crate::fill::{self, Graded};
use crate::{analyse_full, Analysis, CaseResult, Clock, Resolution};
use fieldsmith_doc::fsm::{self, LiterateAssert};
use fieldsmith_doc::Document;
use serde::{Deserialize, Serialize};

/// Evaluated result of a single `@assert` / `assert` engineering contract.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssertOutcome {
    pub label: String,
    pub metric: String,
    pub target: String,
    pub tolerance: String,
    pub unit: String,
    pub value: f64,
    pub error_or_margin: String,
    pub passed: bool,
}

/// Summary of evaluating all contracts on a `.fsm` document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VerificationReport {
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub all_passed: bool,
    pub outcomes: Vec<AssertOutcome>,
}

fn find_case<'a>(cases: &'a [CaseResult], selector: &str) -> Option<&'a CaseResult> {
    if selector.is_empty() {
        return cases.first();
    }
    if let Ok(idx1) = selector.parse::<usize>() {
        if idx1 >= 1 && idx1 <= cases.len() {
            return cases.get(idx1 - 1);
        }
    }
    cases
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(selector) || c.name.contains(selector))
}

/// Parse a 1-based modal index from `mode_<k>` or `mode_<k>_hz` (`k >= 1`).
pub fn parse_mode_metric_index(metric: &str) -> Option<usize> {
    let m = metric.trim();
    let rest = m.strip_prefix("mode_")?;
    let num_str = rest.strip_suffix("_hz").unwrap_or(rest);
    let idx1: usize = num_str.parse().ok()?;
    (idx1 >= 1).then_some(idx1)
}

/// Minimum modal eigenpair count required to evaluate `doc_modes` and `asserts`.
pub fn required_modes_for_asserts(
    doc_modes: Option<usize>,
    asserts: &[LiterateAssert],
) -> Option<usize> {
    let mut needed = doc_modes.unwrap_or(0);
    for a in asserts {
        let (_, m) = crate::uq::strip_quantile_prefix(&a.metric);
        if m == "mode_split_12_pct" {
            needed = needed.max(2);
        } else if let Some(idx1) = parse_mode_metric_index(m) {
            needed = needed.max(idx1);
        }
    }
    (needed > 0).then_some(needed)
}

/// Whether an `@assert` / `assert` metric requires a [`Graded`] lattice re-solve when `doc.fill`
/// is present.
pub fn is_graded_assert_metric(metric: &str) -> bool {
    let (_, m) = crate::uq::strip_quantile_prefix(metric);
    if m.starts_with("graded.")
        || m.starts_with("hx_")
        || matches!(
            m,
            "graded_mass_g"
                | "mass_saved_pct"
                | "mass_g"
                | "solid_mass_g"
                | "yield_utilization"
                | "yield_util"
                | "buckling_utilization"
                | "buckling_util"
                | "hot_outlet_temp_c"
                | "cold_outlet_temp_c"
                | "pressure_drop_kpa"
                | "pumping_power_w"
        )
    {
        return true;
    }
    if let Some((f, _)) = m.split_once(':') {
        return matches!(
            f.trim(),
            "yield_utilization" | "yield_util" | "buckling_utilization" | "buckling_util"
        );
    }
    false
}

/// Resolve a named contract metric (`compliance`, `max_vm_elem:2`, `graded.deflection`,
/// `graded.yield_utilization`, `graded.buckling_utilization`, `mode_1`, `mass_saved_pct`,
/// `max_plastic_strain`, etc.) from a solved `Analysis`.
pub fn resolve_assert_metric(
    metric: &str,
    a: &Analysis,
    g: Option<&Graded>,
) -> Result<f64, String> {
    let m = metric.trim();
    if crate::uq::strip_quantile_prefix(m).0.is_some() {
        return Err(format!(
            "quantile contract metric '{m}' requires document uncertainty propagation (use verify_document)"
        ));
    }
    if m.starts_with("sys.") || m.starts_with("sys_") || m.starts_with("section.") {
        let vis = a
            .system
            .as_ref()
            .ok_or_else(|| format!("metric '{m}' requires a `system` block"))?;
        if let Some(res) = crate::declarative_system::resolve_system_visual_metric(vis, m) {
            return res;
        }
    }
    if let Some(mkey) = m.strip_prefix("machine.") {
        let mt = a
            .machine
            .as_ref()
            .ok_or_else(|| format!("metric '{m}' requires a `machine` block"))?;
        return match mkey.trim() {
            "uncomp_rms_um" => Ok(mt.stats.uncomp_rms_um),
            "uncomp_max_um" => Ok(mt.stats.uncomp_max_um),
            "comp_rms_um" => Ok(mt.stats.comp_rms_um),
            "comp_max_um" => Ok(mt.stats.comp_max_um),
            "improvement_pct" => Ok(mt.stats.improvement_pct),
            "n_cutting" => Ok(mt.stats.n_cutting as f64),
            "compliance_z_max" => Ok(mt.compliance_map.max),
            "compliance_z_min" => Ok(mt.compliance_map.min),
            "gantry_mode_hz" => Ok(mt.modes.first().map(|md| md.freq_hz).unwrap_or(0.0)),
            "spindle_rpm" => Ok(mt.engagement.spindle_rpm),
            "tooth_passing_hz" => Ok(mt.engagement.tooth_passing_hz),
            "slot_ramp_moves" => Ok(mt.engagement.slot_ramp_moves as f64),
            "slot_moves" => Ok(mt.engagement.slot_moves as f64),
            "chatter_hazard_moves" => Ok(mt.engagement.chatter_hazard_moves as f64),
            "open_step_chatter_moves" => Ok(mt.engagement.open_step_chatter_moves as f64),
            "max_chatter_risk" => Ok(mt.engagement.max_chatter_risk),
            "max_open_step_chatter_risk" => Ok(mt.engagement.max_open_step_chatter_risk),
            "mean_stepover_woc_pct" | "mean_open_woc_pct" => Ok(mt.engagement.mean_open_woc_pct),
            "climb_cutting_mm" => Ok(mt.engagement.climb_cutting_mm),
            "conventional_cutting_mm" => Ok(mt.engagement.conventional_cutting_mm),
            "climb_frac_pct" => Ok(mt.engagement.climb_frac_pct),
            "conventional_frac_pct" => Ok(mt.engagement.conventional_frac_pct),
            "bidirectional_nod_risk" => Ok(if mt.engagement.bidirectional_nod_risk {
                1.0
            } else {
                0.0
            }),
            other => Err(format!("unknown machine @assert metric 'machine.{other}'")),
        };
    }
    if let Some(ckey) = m.strip_prefix("channel.") {
        let ch = a
            .channel
            .as_ref()
            .ok_or_else(|| format!("metric '{m}' requires a `channel` statement"))?;
        return match ckey.trim() {
            "converged" => Ok(if ch.converged { 1.0 } else { 0.0 }),
            "iterations" => Ok(ch.iterations as f64),
            "wall_residual_c" => Ok(ch.final_wall_residual_c),
            "q_1d_w" => Ok(ch.q_1d_w),
            "q_3d_w" => Ok(ch.q_3d_w),
            "energy_balance_rel_err" => Ok(ch.energy_balance_rel_err),
            "energy_balance_pct" => Ok(100.0 * ch.energy_balance_rel_err),
            "pressure_drop_mpa" => Ok(ch.profile.viscous_pressure_drop_mpa),
            "pressure_drop_kpa" => Ok(ch.profile.viscous_pressure_drop_mpa * 1e3),
            "outlet_pressure_mpa" => Ok(ch.profile.outlet_pressure_mpa),
            "outlet_temp_c" => Ok(ch.profile.outlet_temp_c),
            "mean_bulk_temp_c" => Ok(ch.profile.mean_bulk_temp_c),
            "mean_h_conv" => Ok(ch.profile.mean_h_conv_w_m2_k),
            "mean_dh_mm" => Ok(ch.profile.mean_hydraulic_diameter_mm),
            "min_area_mm2" => Ok(ch.profile.min_area_mm2),
            "max_area_mm2" => Ok(ch.profile.max_area_mm2),
            "wall_max_c" => Ok(ch.converged_wall_max_c),
            "wall_mean_c" => Ok(ch.converged_wall_mean_c),
            "initial_wall_max_c" => Ok(ch.initial_wall_max_c),
            "max_clearance_change_um" => Ok(ch.max_clearance_change_um),
            "fill_rho_mean" => Ok(ch.profile.mean_fill_rho.unwrap_or(0.0)),
            "fill_porosity_mean" => Ok(ch.profile.mean_porosity.unwrap_or(0.0)),
            "fill_perm_mean_mm2" => Ok(ch.profile.mean_permeability_mm2.unwrap_or(0.0)),
            "fill_awet_mean_per_mm" => Ok(ch.profile.mean_wetted_area_per_mm.unwrap_or(0.0)),
            other => Err(format!("unknown channel @assert metric 'channel.{other}'")),
        };
    }
    if m == "mode_split_12_pct" {
        let freqs = &a
            .modes
            .as_ref()
            .ok_or_else(|| format!("metric '{m}' requires a modal solve (`solve modes=...`)"))?
            .frequencies;
        if freqs.len() < 2 {
            return Err("mode_split_12_pct requires at least 2 modes".into());
        }
        let mean = 0.5 * (freqs[0] + freqs[1]).max(1e-12);
        return Ok(100.0 * (freqs[1] - freqs[0]).abs() / mean);
    }
    if m.starts_with("mode_") {
        let idx1 =
            parse_mode_metric_index(m).ok_or_else(|| format!("invalid mode metric '{m}'"))?;
        let freqs = &a
            .modes
            .as_ref()
            .ok_or_else(|| format!("metric '{m}' requires a modal solve (`solve modes=...`)"))?
            .frequencies;
        return freqs
            .get(idx1 - 1)
            .copied()
            .ok_or_else(|| format!("metric '{m}' out of range ({} modes solved)", freqs.len()));
    }
    match m {
        "mass_g" => return Ok(g.map(|gr| gr.mass_g).unwrap_or(a.mass_g)),
        "solid_mass_g" => return Ok(g.map(|gr| gr.solid_mass_g).unwrap_or(a.mass_g)),
        "graded_mass_g" => {
            return g
                .map(|gr| gr.mass_g)
                .ok_or_else(|| "graded_mass_g requires a fill statement".into())
        }
        "mass_saved_pct" => {
            let gr = g.ok_or_else(|| "mass_saved_pct requires a fill statement".to_string())?;
            if gr.solid_mass_g <= 0.0 {
                return Ok(0.0);
            }
            return Ok(100.0 * (1.0 - gr.mass_g / gr.solid_mass_g));
        }
        "min_peak_peel" => return Ok(a.min_peak_peel),
        "max_peak_peel" => return Ok(a.max_peak_peel),
        "overhang_fraction" => return Ok(a.overhang.overhang_fraction),
        "overhang_pct" => return Ok(100.0 * a.overhang.overhang_fraction),
        "overhang_area_mm2" | "overhang_area" => return Ok(a.overhang.overhang_area_mm2),
        "max_overhang_deg" | "overhang_deg" => return Ok(a.overhang.max_overhang_deg),
        _ => {}
    }

    let hx_key = m.strip_prefix("graded.").unwrap_or(m);
    if matches!(
        hx_key,
        "hx_pressure_drop_kpa"
            | "pressure_drop_kpa"
            | "hx_cold_pressure_drop_kpa"
            | "hx_darcy_share_pct"
            | "hx_hot_pumping_power_w"
            | "hx_pumping_power_w"
            | "pumping_power_w"
            | "hx_permeability_mm2"
            | "hx_area_density_per_m"
            | "hx_wetted_area_cm2"
            | "hx_hydraulic_diam_mm"
            | "hx_reynolds"
            | "hx_ua_w_k"
            | "hx_ntu"
            | "hx_effectiveness"
            | "hx_heat_duty_w"
            | "hx_power_density_kw_l"
            | "hot_outlet_temp_c"
            | "hx_hot_outlet_temp_c"
            | "cold_outlet_temp_c"
            | "hx_cold_outlet_temp_c"
    ) {
        let gr = g.ok_or_else(|| format!("metric '{m}' requires a `fill` statement"))?;
        let hx = gr
            .hx
            .as_ref()
            .ok_or_else(|| format!("metric '{m}' requires an `hx` statement"))?;
        return Ok(match hx_key {
            "hx_pressure_drop_kpa" | "pressure_drop_kpa" => hx.pressure_drop_kpa,
            "hx_cold_pressure_drop_kpa" => hx.cold_pressure_drop_kpa,
            "hx_darcy_share_pct" => hx.darcy_share_pct,
            "hx_hot_pumping_power_w" => hx.hot_pumping_power_w,
            "hx_pumping_power_w" | "pumping_power_w" => hx.pumping_power_w,
            "hx_permeability_mm2" => hx.effective_permeability_mm2,
            "hx_area_density_per_m" => hx.mean_area_density_per_m,
            "hx_wetted_area_cm2" => hx.wetted_area_cm2,
            "hx_hydraulic_diam_mm" => hx.mean_hydraulic_diam_mm,
            "hx_reynolds" => hx.mean_reynolds,
            "hx_ua_w_k" => hx.ua_w_k,
            "hx_ntu" => hx.ntu,
            "hx_effectiveness" => hx.effectiveness,
            "hx_heat_duty_w" => hx.heat_duty_w,
            "hx_power_density_kw_l" => hx.power_density_kw_per_l,
            "hot_outlet_temp_c" | "hx_hot_outlet_temp_c" => hx.hot_outlet_temp_c,
            "cold_outlet_temp_c" | "hx_cold_outlet_temp_c" => hx.cold_outlet_temp_c,
            _ => unreachable!(),
        });
    }

    let (use_graded, rest) = if let Some(r) = m.strip_prefix("graded.") {
        (true, r)
    } else if let Some(r) = m.strip_prefix("solid.") {
        (false, r)
    } else {
        (false, m)
    };

    let (field, case_sel) = match rest.split_once(':') {
        Some((f, cs)) => (f.trim(), cs.trim()),
        None => (rest.trim(), ""),
    };

    if matches!(
        field,
        "yield_utilization" | "yield_util" | "buckling_utilization" | "buckling_util"
    ) {
        let gr = g.ok_or_else(|| format!("metric '{m}' requires a graded fill solve"))?;
        if gr.cases.is_empty() {
            return Err(format!(
                "metric '{m}' requires at least one mechanical case"
            ));
        }
        let ci = if case_sel.is_empty() {
            Some(0)
        } else if let Ok(idx1) = case_sel.parse::<usize>() {
            (idx1 >= 1 && idx1 <= gr.cases.len()).then_some(idx1 - 1)
        } else {
            gr.cases
                .iter()
                .position(|c| c.name.eq_ignore_ascii_case(case_sel) || c.name.contains(case_sel))
        }
        .ok_or_else(|| format!("metric '{m}': no graded mechanical case matching '{case_sel}'"))?;

        return match field {
            "yield_utilization" | "yield_util" => gr
                .yield_utilization
                .get(ci)
                .and_then(|v| *v)
                .ok_or_else(|| {
                    format!("metric '{m}' requires a material with positive yield strength")
                }),
            _ => gr
                .buckling_utilization
                .get(ci)
                .copied()
                .ok_or_else(|| format!("metric '{m}': case index {ci} out of range")),
        };
    }

    if matches!(
        field,
        "peak_transient_vm"
            | "peak_transient_vm_elem"
            | "peak_transient_von_mises"
            | "peak_transient_disp"
            | "peak_transient_displacement"
            | "t_at_peak_vm"
            | "t_at_peak_vm_s"
            | "final_max_temp"
            | "final_min_temp"
            | "final_vm_elem"
            | "steady_limit_vm_elem"
            | "shock_amplification"
    ) {
        if a.transient.is_empty() {
            return Err(format!(
                "metric '{m}' requires a transient thermal solve (`solve t_end=...`)"
            ));
        }
        let tr = if case_sel.is_empty() {
            a.transient.first()
        } else if let Ok(idx1) = case_sel.parse::<usize>() {
            (idx1 >= 1 && idx1 <= a.transient.len()).then(|| &a.transient[idx1 - 1])
        } else {
            a.transient.iter().find(|r| {
                r.case_name.eq_ignore_ascii_case(case_sel) || r.case_name.contains(case_sel)
            })
        }
        .ok_or_else(|| format!("metric '{m}': no transient thermal case matching '{case_sel}'"))?;
        return match field {
            "peak_transient_vm" | "peak_transient_vm_elem" => Ok(tr.peak_vm_elem),
            "peak_transient_von_mises" => Ok(tr.peak_von_mises),
            "peak_transient_disp" | "peak_transient_displacement" => Ok(tr.peak_displacement),
            "t_at_peak_vm" | "t_at_peak_vm_s" => Ok(tr.t_at_peak_vm_s),
            "final_max_temp" => Ok(tr.final_max_temp_c),
            "final_min_temp" => Ok(tr.final_min_temp_c),
            "final_vm_elem" => Ok(tr.final_vm_elem),
            "steady_limit_vm_elem" => tr.steady_limit_vm_elem.ok_or_else(|| {
                format!(
                    "case '{}' has no anchored steady-state conduction limit",
                    tr.case_name
                )
            }),
            "shock_amplification" => tr.shock_amplification.ok_or_else(|| {
                format!(
                    "case '{}' has zero or unanchored steady-state stress",
                    tr.case_name
                )
            }),
            _ => unreachable!(),
        };
    }

    if matches!(
        field,
        "max_contact_pressure"
            | "contact_pressure"
            | "contact_force_n"
            | "contact_force"
            | "contact_area_ratio"
            | "active_contact_area_mm2"
            | "max_penetration_mm"
            | "max_liftoff_mm"
            | "liftoff_mm"
    ) {
        let graded_cases_vec: Vec<CaseResult> = g
            .map(|gr| {
                gr.cases
                    .iter()
                    .chain(gr.thermal_cases.iter())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let pool: &[CaseResult] = if use_graded {
            if graded_cases_vec.is_empty() {
                return Err(format!("metric '{m}' requires a graded fill solve"));
            }
            &graded_cases_vec
        } else {
            &a.cases
        };
        let (case_part, contact_id_opt) = match case_sel.split_once('/') {
            Some((cp, cid)) => (cp.trim(), Some(cid.trim())),
            None => (case_sel, None),
        };
        // Resolve case + optional contact patch ID (`metric:2`, `metric:Prying`, `metric:seat`, `metric:Prying/seat`).
        let (case, contact_filter): (&CaseResult, Option<&str>) = if case_part.is_empty() {
            let c = pool
                .iter()
                .find(|c| !c.contact_reports.is_empty())
                .or_else(|| pool.first())
                .ok_or_else(|| format!("metric '{m}': no solved cases"))?;
            (c, contact_id_opt)
        } else if let Some(c) = find_case(pool, case_part) {
            (c, contact_id_opt)
        } else if contact_id_opt.is_none() {
            let c = pool
                .iter()
                .find(|c| {
                    c.contact_reports
                        .iter()
                        .any(|r| r.id.eq_ignore_ascii_case(case_part))
                })
                .ok_or_else(|| {
                    format!("metric '{m}': no case or contact patch matching '{case_part}'")
                })?;
            (c, Some(case_part))
        } else {
            return Err(format!(
                "metric '{m}': no solved case matching '{case_part}'"
            ));
        };
        if case.contact_reports.is_empty() {
            return Err(format!(
                "metric '{m}': case '{}' has no unilateral contact patches (`contact ...`)",
                case.name
            ));
        }
        let selected: Vec<&crate::ContactReport> = match contact_filter {
            Some(cid) => {
                let v: Vec<_> = case
                    .contact_reports
                    .iter()
                    .filter(|r| r.id.eq_ignore_ascii_case(cid))
                    .collect();
                if v.is_empty() {
                    return Err(format!(
                        "metric '{m}': case '{}' has no contact patch named '{cid}'",
                        case.name
                    ));
                }
                v
            }
            None => case.contact_reports.iter().collect(),
        };
        return match field {
            "max_contact_pressure" | "contact_pressure" => Ok(selected
                .iter()
                .map(|r| r.max_contact_pressure_mpa)
                .fold(0.0, f64::max)),
            "contact_force_n" | "contact_force" => {
                Ok(selected.iter().map(|r| r.contact_force_n).sum())
            }
            "active_contact_area_mm2" => Ok(selected.iter().map(|r| r.active_area_mm2).sum()),
            "contact_area_ratio" => {
                let active: f64 = selected.iter().map(|r| r.active_area_mm2).sum();
                let total: f64 = selected.iter().map(|r| r.total_area_mm2).sum();
                Ok(if total > 0.0 {
                    (active / total).clamp(0.0, 1.0)
                } else {
                    0.0
                })
            }
            "max_penetration_mm" => Ok(selected
                .iter()
                .map(|r| r.max_penetration_mm)
                .fold(0.0, f64::max)),
            "max_liftoff_mm" | "liftoff_mm" => Ok(selected
                .iter()
                .map(|r| r.max_liftoff_mm)
                .fold(0.0, f64::max)),
            _ => unreachable!(),
        };
    }

    if matches!(
        field,
        "hertz_p0" | "hertz_p0_wedge" | "hertz_yield_sf" | "hertz_brinell_sf" | "hertz_e_star"
    ) {
        let pool: &[CaseResult] = &a.cases;
        let (case_part, hertz_id_opt) = match case_sel.split_once('/') {
            Some((cp, hid)) => (cp.trim(), Some(hid.trim())),
            None => (case_sel, None),
        };
        let (case, hertz_filter): (&CaseResult, Option<&str>) = if case_part.is_empty() {
            let c = pool
                .iter()
                .find(|c| !c.hertz_reports.is_empty())
                .or_else(|| pool.first())
                .ok_or_else(|| format!("metric '{m}': no solved cases"))?;
            (c, hertz_id_opt)
        } else if let Some(c) = find_case(pool, case_part) {
            (c, hertz_id_opt)
        } else if hertz_id_opt.is_none() {
            let c = pool
                .iter()
                .find(|c| {
                    c.hertz_reports
                        .iter()
                        .any(|r| r.id.eq_ignore_ascii_case(case_part))
                })
                .ok_or_else(|| {
                    format!("metric '{m}': no case or hertz contact matching '{case_part}'")
                })?;
            (c, Some(case_part))
        } else {
            return Err(format!(
                "metric '{m}': no solved case matching '{case_part}'"
            ));
        };
        if case.hertz_reports.is_empty() {
            return Err(format!(
                "metric '{m}': case '{}' has no hertz contacts (`hertz ...`)",
                case.name
            ));
        }
        let selected: Vec<&crate::HertzContactReport> = match hertz_filter {
            Some(hid) => {
                let v: Vec<_> = case
                    .hertz_reports
                    .iter()
                    .filter(|r| r.id.eq_ignore_ascii_case(hid))
                    .collect();
                if v.is_empty() {
                    return Err(format!(
                        "metric '{m}': case '{}' has no hertz contact named '{hid}'",
                        case.name
                    ));
                }
                v
            }
            None => case.hertz_reports.iter().collect(),
        };
        return match field {
            "hertz_p0" => Ok(selected.iter().map(|r| r.p0_mpa).fold(0.0, f64::max)),
            "hertz_p0_wedge" => Ok(selected.iter().map(|r| r.p0_wedge_mpa).fold(0.0, f64::max)),
            "hertz_yield_sf" => Ok(selected
                .iter()
                .map(|r| r.yield_sf)
                .fold(f64::INFINITY, f64::min)),
            "hertz_brinell_sf" => Ok(selected
                .iter()
                .map(|r| r.brinell_sf)
                .fold(f64::INFINITY, f64::min)),
            "hertz_e_star" => Ok(selected[0].e_star_mpa),
            _ => unreachable!(),
        };
    }

    if field.starts_with("part.") || field.starts_with("mat.") {
        let case = find_case(&a.cases, case_sel)
            .ok_or_else(|| format!("metric '{m}': no solved case matching '{case_sel}'"))?;
        let (mat_target, sub_field) = if let Some(sf) = field.strip_prefix("part.") {
            (None, sf.trim())
        } else {
            let rest_mat = field.strip_prefix("mat.").unwrap();
            let (mid, sf) = rest_mat
                .split_once('.')
                .ok_or_else(|| format!("metric '{m}': expected mat.<material_id>.<field>"))?;
            (Some(mid.trim()), sf.trim())
        };
        if let Some(ms) = if let Some(mid) = mat_target {
            case.material_summaries
                .iter()
                .find(|s| s.material_id.eq_ignore_ascii_case(mid))
        } else {
            case.material_summaries
                .iter()
                .find(|s| s.is_primary)
                .or_else(|| case.material_summaries.first())
        } {
            return match sub_field {
                "max_vm_elem" | "vm" => Ok(ms.max_vm_elem),
                "safety_factor" | "min_safety_factor" | "sf" => Ok(ms.safety_factor),
                "max_displacement" | "max_disp" | "deflection" => Ok(ms.max_displacement),
                "max_uz" | "bow_z" => Ok(ms.max_uz),
                "mass_g" => Ok(ms.mass_g),
                "volume_mm3" | "vol_mm3" => Ok(ms.volume_mm3),
                _ => Err(format!(
                    "unknown per-material @assert field '{sub_field}' in '{m}'"
                )),
            };
        } else if mat_target.is_none() {
            // Single-material fallback when `material_summaries` is omitted on single-volume parts.
            return match sub_field {
                "max_vm_elem" | "vm" => Ok(case.max_vm_elem),
                "safety_factor" | "min_safety_factor" | "sf" => {
                    Ok(a.yield_strength / case.max_vm_elem.max(1e-12))
                }
                "max_displacement" | "max_disp" | "deflection" => Ok(case.max_displacement),
                "max_uz" | "bow_z" => Ok((0..a.mesh.nodes.len())
                    .map(|n| case.u.get(3 * n + 2).copied().unwrap_or(0.0).abs())
                    .fold(0.0, f64::max)),
                "mass_g" => Ok(a.mass_g),
                "volume_mm3" | "vol_mm3" => Ok((0..a.mesh.tets.len())
                    .map(|e| a.mesh.tet_volume(e).abs())
                    .sum()),
                _ => Err(format!(
                    "unknown per-material @assert field '{sub_field}' in '{m}'"
                )),
            };
        } else {
            return Err(format!(
                "metric '{m}': material '{}' not found in assembly summaries",
                mat_target.unwrap_or("")
            ));
        }
    }

    let graded_cases_vec: Vec<CaseResult> = g
        .map(|gr| {
            gr.cases
                .iter()
                .chain(gr.thermal_cases.iter())
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    let pool: &[CaseResult] = if use_graded {
        if graded_cases_vec.is_empty() {
            return Err(format!("metric '{m}' requires a graded fill solve"));
        }
        &graded_cases_vec
    } else {
        &a.cases
    };

    let case = if case_sel.is_empty() && matches!(field, "max_temp" | "min_temp") {
        pool.iter().find(|c| c.temperature.is_some())
    } else {
        find_case(pool, case_sel)
    }
    .ok_or_else(|| format!("metric '{m}': no solved case matching '{case_sel}'"))?;

    match field {
        "max_displacement" | "max_disp" | "deflection" => Ok(case.max_displacement),
        "max_vm_elem" | "vm" => Ok(case.max_vm_elem),
        "max_von_mises" => Ok(case.max_von_mises),
        "min_safety_factor" | "safety_factor" => Ok(a.yield_strength / case.max_vm_elem.max(1e-12)),
        "max_layer_peel" | "layer_peel" | "peel" => Ok(case.max_layer_peel),
        "compliance" => Ok(case.compliance),
        "max_plastic_strain" | "plastic_strain" => {
            Ok(case.plastic_strain_elem.iter().copied().fold(0.0, f64::max))
        }
        "max_temp" => {
            let t = case
                .temperature
                .as_deref()
                .ok_or_else(|| format!("case '{}' has no thermal field", case.name))?;
            Ok(t.iter().copied().fold(f64::NEG_INFINITY, f64::max))
        }
        "min_temp" => {
            let t = case
                .temperature
                .as_deref()
                .ok_or_else(|| format!("case '{}' has no thermal field", case.name))?;
            Ok(t.iter().copied().fold(f64::INFINITY, f64::min))
        }
        "resultant_mag" => {
            let r = case
                .load_reports
                .first()
                .ok_or_else(|| format!("case '{}' has no load report", case.name))?
                .resultant;
            Ok((r[0] * r[0] + r[1] * r[1] + r[2] * r[2]).sqrt())
        }
        _ => Err(format!("unknown @assert metric '{m}'")),
    }
}

/// Check an already-resolved scalar `val` against a [`LiterateAssert`] bound or tolerance.
pub fn check_assert_target(asrt: &LiterateAssert, val: f64) -> Result<(f64, String, bool), String> {
    let tgt = asrt.target.trim();
    let tol_raw = asrt.tolerance.trim();

    if let Some(rhs) = tgt.strip_prefix("<=").or_else(|| tgt.strip_prefix('≤')) {
        let bound: f64 = rhs
            .trim()
            .parse()
            .map_err(|_| format!("bad @assert bound '{tgt}'"))?;
        let ok = val <= bound;
        let margin = format!("{:+.4}", val - bound);
        return Ok((val, margin, ok));
    }
    if let Some(rhs) = tgt.strip_prefix(">=").or_else(|| tgt.strip_prefix('≥')) {
        let bound: f64 = rhs
            .trim()
            .parse()
            .map_err(|_| format!("bad @assert bound '{tgt}'"))?;
        let ok = val >= bound;
        let margin = format!("{:+.4}", val - bound);
        return Ok((val, margin, ok));
    }
    if let Some(rhs) = tgt.strip_prefix('<') {
        let bound: f64 = rhs
            .trim()
            .parse()
            .map_err(|_| format!("bad @assert bound '{tgt}'"))?;
        let ok = val < bound;
        let margin = format!("{:+.4}", val - bound);
        return Ok((val, margin, ok));
    }
    if let Some(rhs) = tgt.strip_prefix('>') {
        let bound: f64 = rhs
            .trim()
            .parse()
            .map_err(|_| format!("bad @assert bound '{tgt}'"))?;
        let ok = val > bound;
        let margin = format!("{:+.4}", val - bound);
        return Ok((val, margin, ok));
    }

    let expected: f64 = tgt
        .parse()
        .map_err(|_| format!("bad @assert target '{tgt}'"))?;
    let abs_err = (val - expected).abs();
    if let Some(pct_str) = tol_raw.strip_suffix('%') {
        let tol_pct: f64 = pct_str
            .trim()
            .trim_start_matches("<=")
            .trim_start_matches('≤')
            .trim()
            .parse()
            .map_err(|_| format!("bad @assert percentage tolerance '{tol_raw}'"))?;
        let denom = expected.abs().max(1e-12);
        let rel_pct = 100.0 * abs_err / denom;
        let ok = rel_pct <= tol_pct;
        return Ok((val, format!("{rel_pct:.2}%"), ok));
    }
    let tol_abs: f64 = tol_raw
        .trim_start_matches("<=")
        .trim_start_matches('≤')
        .trim_start_matches('±')
        .trim()
        .parse()
        .unwrap_or(1e-3);
    let ok = abs_err <= tol_abs;
    Ok((val, format!("±{abs_err:.4}"), ok))
}

/// Evaluate a single [`LiterateAssert`] against solved solid/modal/graded results.
pub fn evaluate_assert(
    asrt: &LiterateAssert,
    a: &Analysis,
    g: Option<&Graded>,
) -> Result<(f64, String, bool), String> {
    let val = resolve_assert_metric(&asrt.metric, a, g)?;
    check_assert_target(asrt, val)
}

/// Evaluate a slice of [`LiterateAssert`] contracts against an already-computed [`Analysis`].
pub fn evaluate_contracts(
    asserts: &[LiterateAssert],
    a: &Analysis,
    g: Option<&Graded>,
) -> Result<VerificationReport, String> {
    let mut outcomes = Vec::with_capacity(asserts.len());
    let mut passed = 0usize;
    for asrt in asserts {
        let (value, error_or_margin, ok) = evaluate_assert(asrt, a, g)?;
        if ok {
            passed += 1;
        }
        outcomes.push(AssertOutcome {
            label: asrt.label.clone(),
            metric: asrt.metric.clone(),
            target: asrt.target.clone(),
            tolerance: asrt.tolerance.clone(),
            unit: asrt.unit.clone(),
            value,
            error_or_margin,
            passed: ok,
        });
    }
    let total = outcomes.len();
    let failed = total - passed;
    Ok(VerificationReport {
        total,
        passed,
        failed,
        all_passed: failed == 0,
        outcomes,
    })
}

/// Evaluate deterministic and `p10.`/`p90.` epistemic quantile contracts against `(a, g)`.
/// When `asserts` contains no quantile contracts, runs zero sensitivity work (`O(0)` overhead).
pub fn evaluate_contracts_with_uq(
    doc: &Document,
    sys_doc: &Document,
    asserts: &[LiterateAssert],
    a: &Analysis,
    g: Option<&Graded>,
    clock: Clock,
) -> Result<(VerificationReport, Option<crate::uq::UqReport>), String> {
    if !crate::uq::has_quantile_asserts(asserts) {
        return Ok((evaluate_contracts(asserts, a, g)?, None));
    }
    let has_epistemic_sources = !doc.uncertainties.is_empty()
        || doc
            .system_block
            .as_ref()
            .is_some_and(|sb| !sb.epistemics.is_empty());
    if !has_epistemic_sources {
        let mut outcomes = Vec::with_capacity(asserts.len());
        let mut passed = 0usize;
        for asrt in asserts {
            let (_, base_m) = crate::uq::strip_quantile_prefix(&asrt.metric);
            let val = resolve_assert_metric(base_m, a, g)?;
            let (value, error_or_margin, ok) = check_assert_target(asrt, val)?;
            if ok {
                passed += 1;
            }
            outcomes.push(AssertOutcome {
                label: asrt.label.clone(),
                metric: asrt.metric.clone(),
                target: asrt.target.clone(),
                tolerance: asrt.tolerance.clone(),
                unit: asrt.unit.clone(),
                value,
                error_or_margin,
                passed: ok,
            });
        }
        let total = outcomes.len();
        let failed = total - passed;
        return Ok((
            VerificationReport {
                total,
                passed,
                failed,
                all_passed: failed == 0,
                outcomes,
            },
            None,
        ));
    }
    let mut needed_metrics = Vec::new();
    for asrt in asserts {
        if let (Some(_), base_m) = crate::uq::strip_quantile_prefix(&asrt.metric) {
            if !needed_metrics.iter().any(|x| x == base_m) {
                needed_metrics.push(base_m.to_string());
            }
        }
    }
    let sdoc = crate::structural_doc(sys_doc);
    let static_solves = crate::case_names(sdoc.as_ref()).len() + sdoc.thermal_cases().len();
    let base_solves = if g.is_some() {
        (2 * static_solves + usize::from(a.modes.is_some())).max(1)
    } else {
        (static_solves + usize::from(a.modes.is_some())).max(1)
    };
    let uq = crate::uq::compute_uq_with_base(
        doc,
        sys_doc,
        a,
        g,
        &[],
        &needed_metrics,
        base_solves,
        clock(),
        clock,
    )
    .map_err(|e| e.0)?;

    let mut outcomes = Vec::with_capacity(asserts.len());
    let mut passed = 0usize;
    for asrt in asserts {
        let (value, error_or_margin, ok) =
            if let (Some(qk), base_m) = crate::uq::strip_quantile_prefix(&asrt.metric) {
                let ms = uq
                    .metrics
                    .iter()
                    .find(|m| m.metric == base_m)
                    .ok_or_else(|| format!("missing UQ summary for '{base_m}'"))?;
                let qval = match qk {
                    crate::uq::QuantileKind::P10 => ms.p10,
                    crate::uq::QuantileKind::P90 => ms.p90,
                };
                check_assert_target(asrt, qval)?
            } else {
                evaluate_assert(asrt, a, g)?
            };
        if ok {
            passed += 1;
        }
        outcomes.push(AssertOutcome {
            label: asrt.label.clone(),
            metric: asrt.metric.clone(),
            target: asrt.target.clone(),
            tolerance: asrt.tolerance.clone(),
            unit: asrt.unit.clone(),
            value,
            error_or_margin,
            passed: ok,
        });
    }
    let total = outcomes.len();
    let failed = total - passed;
    Ok((
        VerificationReport {
            total,
            passed,
            failed,
            all_passed: failed == 0,
            outcomes,
        },
        Some(uq),
    ))
}

/// Run the document's required solver pass(es) (solid, modal if `solve modes=...`, graded TPMS if
/// `fill ...`, plus `O(1)`-solve adjoint FOSM UQ if any `p10.`/`p90.` contracts exist) and evaluate
/// all `doc.asserts` (plus any header `@assert:` lines from `raw_fsm` if `doc.asserts` is empty).
pub fn verify_document(
    doc: &Document,
    raw_fsm: Option<&str>,
    res: Resolution,
    clock: Clock,
) -> Result<(Analysis, Option<Graded>, VerificationReport), String> {
    let asserts: Vec<LiterateAssert> = if !doc.asserts.is_empty() {
        doc.asserts.clone()
    } else if let Some(src) = raw_fsm {
        fsm::parse_literate_header(src)
            .map(|h| h.asserts)
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let am_needed = asserts
        .iter()
        .any(|a| a.metric.contains("peel") || a.metric.contains("overhang"));
    let solve_doc: std::borrow::Cow<'_, Document> = if am_needed && doc.solve.build.is_none() {
        let mut d = doc.clone();
        d.solve.build = Some([0.0, 0.0]);
        std::borrow::Cow::Owned(d)
    } else {
        std::borrow::Cow::Borrowed(doc)
    };

    let sys_cow =
        crate::declarative_system::resolve_system_doc(solve_doc.as_ref()).map_err(|e| e.0)?;

    let need_graded =
        sys_cow.fill.is_some() && asserts.iter().any(|a| is_graded_assert_metric(&a.metric));

    let modes_count = required_modes_for_asserts(sys_cow.solve.modes, &asserts);

    let analysis =
        analyse_full(sys_cow.as_ref(), res, clock, modes_count, false).map_err(|e| e.0)?;
    let graded_opt = if need_graded {
        Some(fill::graded_of(sys_cow.as_ref(), &analysis, clock, false).map_err(|e| e.0)?)
    } else {
        None
    };

    let (report, _uq) = evaluate_contracts_with_uq(
        solve_doc.as_ref(),
        sys_cow.as_ref(),
        &asserts,
        &analysis,
        graded_opt.as_ref(),
        clock,
    )?;
    Ok((analysis, graded_opt, report))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zero_clock() -> f64 {
        0.0
    }

    #[test]
    fn verify_document_checks_exact_percentage_and_inequality_contracts() {
        let src = "\
fieldsmith 1
name \"Contract Test Cantilever\"
material al7075
box beam size=(40, 10, 10) at=(20, 5, 5)
region root = beam.nx
region tip = beam.px
support clamp root fixed=xyz
load push tip force=(0, 0, -500)
assert \"Tip load resultant\" metric=\"resultant_mag\" target=\"500\" tol=\"0.5%\" unit=\"N\"
assert \"Deflection positive\" metric=\"max_displacement\" target=\">= 0.01\" tol=\">= 0.01\" unit=\"mm\"
assert \"Peak stress bounded\" metric=\"max_vm_elem\" target=\"<= 250\" tol=\"<= 250\" unit=\"MPa\"
";
        let doc = fsm::parse(src).expect("parse");
        let (_a, _g, rep) =
            verify_document(&doc, Some(src), Resolution::Dofs(8_000), zero_clock).expect("verify");
        assert_eq!(rep.total, 3);
        assert!(rep.all_passed, "expected all 3 contracts to pass: {rep:?}");

        let mut failing_doc = doc.clone();
        failing_doc.asserts.push(LiterateAssert {
            label: "Impossible stress cap".into(),
            metric: "max_vm_elem".into(),
            target: "<= 0.001".into(),
            tolerance: "<= 0.001".into(),
            unit: "MPa".into(),
        });
        let (_a2, _g2, rep2) =
            verify_document(&failing_doc, None, Resolution::Dofs(8_000), zero_clock)
                .expect("verify with failing contract");
        assert!(!rep2.all_passed);
        assert_eq!(rep2.failed, 1);
    }

    #[test]
    fn verify_document_evaluates_p90_and_p10_epistemic_quantile_contracts() {
        let src = "\
fieldsmith 1
name \"Quantile Contract Cantilever\"
material ss316l
let d = 10
box beam size=(80, d, 12) at=(40, 0, 0)
region root = beam.nx
region tip = beam.px
support clamp root fixed=xyz
load pull tip force=(0, -600, 0)
uncertainty \"Machining depth\" param=d std=0.35 unit=\"mm\"
uncertainty \"Load jitter\" param=\"pull.force.1\" cv=0.10 unit=\"N\"
assert \"Deterministic stress\" metric=\"max_vm_elem\" target=\"<= 265\" unit=\"MPa\"
assert \"Robust p90 stress\" metric=\"p90.max_vm_elem\" target=\"<= 265\" unit=\"MPa\"
assert \"Robust p10 safety factor\" metric=\"p10.min_safety_factor\" target=\">= 1.3\"
";
        let doc = fsm::parse(src).expect("parse quantile contract doc");
        let (_a, _g, rep) = verify_document(&doc, Some(src), Resolution::Dofs(8_000), zero_clock)
            .expect("verify quantile contracts");
        assert_eq!(rep.total, 3);
        let p50_vm = rep.outcomes[0].value;
        let p90_vm = rep.outcomes[1].value;
        assert!(
            p90_vm > p50_vm + 15.0,
            "expected p90.max_vm_elem ({p90_vm:.2}) > p50 ({p50_vm:.2}) + 15 MPa"
        );
        // Tightening the p90 cap between p50 and p90 proves deterministic passes while p90 fails!
        let mid_cap = 0.5 * (p50_vm + p90_vm);
        let mut tight_doc = doc.clone();
        tight_doc.asserts[0].target = format!("<= {mid_cap:.2}");
        tight_doc.asserts[1].target = format!("<= {mid_cap:.2}");
        let (_a2, _g2, rep2) =
            verify_document(&tight_doc, None, Resolution::Dofs(8_000), zero_clock)
                .expect("verify tight p90");
        assert!(
            rep2.outcomes[0].passed && !rep2.outcomes[1].passed,
            "expected deterministic p50 to pass and epistemic p90 to fail at cap {mid_cap:.2}: {rep2:?}"
        );
    }

    #[test]
    fn verify_document_evaluates_unilateral_contact_and_liftoff_contracts() {
        let src = "\
fieldsmith 1
name \"Unilateral Contact Contract Flange\"
material ti64
box flange size=(40, 10, 6) at=(20, 5, 3)
box bolt_pad size=(6, 10, 2) at=(10, 5, 7)
box tip_pad size=(6, 10, 2) at=(37, 5, 7)
region bolt_head = bolt_pad.pz
region bed = flange.nz
region tip = tip_pad.pz
support clamp bolt_head fixed=xyz
contact seat bed k=50000 gap=0
load pry tip force=(0, 0, 300) case=\"Prying\"
assert \"Partial contact ratio\" metric=\"contact_area_ratio:Prying\" target=\"<= 0.55\"
assert \"Positive prying amplification\" metric=\"contact_force_n:Prying\" target=\">= 800\" unit=\"N\"
assert \"Heel liftoff develops\" metric=\"max_liftoff_mm:Prying\" target=\">= 0.05\" unit=\"mm\"
assert \"Toe bearing pressure\" metric=\"max_contact_pressure:Prying/seat\" target=\">= 10\" unit=\"MPa\"
";
        let doc = fsm::parse(src).expect("parse contact contract doc");
        let (a, _g, rep) = verify_document(&doc, Some(src), Resolution::Dofs(10_000), zero_clock)
            .expect("verify contact contracts");
        assert_eq!(rep.total, 4);
        assert!(
            rep.all_passed,
            "expected all 4 unilateral contact contracts to pass: {rep:?}"
        );
        assert_eq!(a.cases[0].contact_reports.len(), 1);
    }

    #[test]
    fn verify_document_evaluates_part_material_and_hertz_brinelling_contracts() {
        let src = "\
fieldsmith 1
name \"Hertz & Multi-Material Clamp Trade Test\"
custommaterial g10_fr4 name=\"G10/FR4\" e=21000 nu=0.14 yield=345 density=1.85 wall=0.4
custommaterial al6061_t6 name=\"Al 6061-T6\" e=69000 nu=0.33 yield=276 density=2.70 wall=0.45
custommaterial al7075_t6 name=\"Al 7075-T6\" e=71000 nu=0.33 yield=503 density=2.81 wall=0.45
custommaterial steel_hw name=\"Steel\" e=200000 nu=0.30 yield=800 density=7.85 wall=0.8
material g10_fr4
let preload = 184.9
let ball_dia = 4.8
let sock_dia = 3.6
let wedge_k = 1.6107
box plate size=(20, 8, 2) at=(0, 0, 1)
box pad_l size=(3, 8, 2) at=(-8.5, 0, -1)
material steel_hw on pad_l
box pad_r size=(3, 8, 2) at=(8.5, 0, -1)
material steel_hw on pad_r
box nut size=(4, 4, 1.5) at=(0, 0, 2.75)
material steel_hw on nut
region sup_l = pad_l.nz
region sup_r = pad_r.nz
region top_nut = nut.pz
support fl sup_l fixed=xyz
support fr sup_r fixed=yz
load pinch top_nut force=(0, 0, -(preload))
hertz socket_rim indenter=steel_hw r=ball_dia / 2 hole_r=sock_dia / 2 force=preload / 2 wedge=wedge_k
assert \"Plate elastic SF\" metric=\"part.safety_factor\" target=\">= 1.2\"
assert \"Hertz p0 matches V78 G10\" metric=\"hertz_p0:socket_rim\" target=\"145.4656\" tol=\"0.5%\" unit=\"MPa\"
assert \"Wedged Hertz stays below yield\" metric=\"hertz_yield_sf:socket_rim\" target=\">= 1.0\"
";
        let doc = fsm::parse(src).expect("parse hertz doc");
        // Round-trip print -> parse preserves `hertz` and let expressions.
        let printed = fsm::print(&doc);
        assert!(printed.contains("hertz socket_rim"), "{printed}");
        assert!(printed.contains("r=ball_dia / 2"), "{printed}");
        let doc_rt = fsm::parse(&printed).expect("re-parse printed hertz doc");
        assert_eq!(doc_rt.hertz_contacts, doc.hertz_contacts);

        let (_a_g10, _, rep_g10) =
            verify_document(&doc, None, Resolution::Dofs(8_000), zero_clock).expect("verify g10");
        assert!(rep_g10.all_passed, "expected G10 to pass: {rep_g10:?}");

        // Swap primary plate material to Al 6061-T6: wedged Hertz p0 (~316.2 MPa) > yield (276 MPa) -> brinells!
        let mut doc_6061 = doc.clone();
        doc_6061.material = "al6061_t6".into();
        let (a_6061, _, rep_6061) =
            verify_document(&doc_6061, None, Resolution::Dofs(8_000), zero_clock)
                .expect("verify 6061");
        assert!(a_6061.cases[0].hertz_reports[0].brinells);
        assert!(
            !rep_6061.outcomes[2].passed,
            "expected Al 6061 hertz_yield_sf < 1.0 to fail"
        );

        // Swap primary plate material to Al 7075-T6: wedged Hertz p0 (~319.6 MPa) < yield (503 MPa) -> elastic!
        let mut doc_7075 = doc.clone();
        doc_7075.material = "al7075_t6".into();
        let (a_7075, _, _rep_7075) =
            verify_document(&doc_7075, None, Resolution::Dofs(8_000), zero_clock)
                .expect("verify 7075");
        assert!(!a_7075.cases[0].hertz_reports[0].brinells);
        assert!(a_7075.cases[0].hertz_reports[0].yield_sf > 1.5);
    }
}
