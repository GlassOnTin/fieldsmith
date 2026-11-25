//! V73 Verification Suite: exact marching-squares contour shape-derivative for section areas.
//! Replaces the locked-grid re-extraction central FD with the exact contour integral
//! ∂A/∂p = -∮ (∂f/∂p)/|∇f| ds on the baseline marching-squares contour (one extraction, exact
//! contour differentiation). Verified against the analytic derivative and the locked-grid FD
//! (Pillar II item 2 residual: exact AD through marching squares).

use fieldsmith_core::declarative_system::{
    section_void_area_shape_derivative, system_metric_derivative_exact,
    system_metric_derivative_for_param,
};
use fieldsmith_doc::fsm;
use fieldsmith_verify::{Check, Report};
use std::f64::consts::PI;
use std::path::PathBuf;

fn read_example(rel: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
}

/// Emit `docs/verification/V73.md`. One-sided targets are 0/1 indicators (the V56 convention).
#[test]
fn v73_report() {
    let mut r = Report::new(
        "V73",
        "Exact Marching-Squares Contour Shape-Derivative ∂A_void/∂p = +∮(∂f/∂p)/|∇f| ds",
    );

    let a23 = fsm::parse(&read_example(
        "analytic/A23-sdf-venturi-section-and-coupled-1d-flow.fsm",
    ))
    .expect("A23 parse");

    // Throat void area A_throat = π·r_throat² → ∂A/∂r_throat = 2π·r_throat = 2π·4 (analytic).
    let exact_throat = section_void_area_shape_derivative(&a23, "A_flow", 40.0, "r_throat", 4.0)
        .expect("exact contour derivative at throat");
    r.check(Check::relative(
        "Exact contour ∂A_throat/∂r_throat = 2π·r_throat (analytic)",
        2.0 * PI * 4.0,
        exact_throat,
        "mm",
        0.01,
    ));

    // The exact contour derivative matches the locked-grid central FD of section.A_flow.min.
    let fd_throat = system_metric_derivative_for_param(&a23, "section.A_flow.min", "r_throat", 4.0)
        .expect("section metric is supported")
        .expect("locked-grid FD");
    r.check(Check::relative(
        "Exact contour matches locked-grid FD ∂(A_flow.min)/∂r_throat",
        fd_throat,
        exact_throat,
        "mm",
        0.01,
    ));

    // The wired production exact-metric path (min reduction selects the throat station) matches analytic.
    let exact_metric = system_metric_derivative_exact(&a23, "section.A_flow.min", "r_throat", 4.0)
        .expect("section metric supported")
        .expect("exact metric derivative");
    r.check(Check::relative(
        "Wired exact metric path (section.A_flow.min, min reduction) = 2π·r_throat",
        2.0 * PI * 4.0,
        exact_metric,
        "mm",
        0.01,
    ));

    // Inlet void area A_inlet = π·r_in² → ∂A/∂r_in = 2π·r_in = 2π·8 (analytic).
    let exact_inlet = section_void_area_shape_derivative(&a23, "A_flow", 0.0, "r_in", 8.0)
        .expect("exact contour derivative at inlet");
    r.check(Check::relative(
        "Exact contour ∂A_inlet/∂r_in = 2π·r_in (analytic)",
        2.0 * PI * 8.0,
        exact_inlet,
        "mm",
        0.01,
    ));

    // Radial sections are excluded from the planar contour method (meridional model).
    let a26 = fsm::parse(&read_example(
        "analytic/A26-radial-annular-diffuser-sections.fsm",
    ))
    .expect("A26 parse");
    let radial_err = section_void_area_shape_derivative(&a26, "A_flow", 10.0, "mdot", 0.5);
    r.check(Check::absolute(
        "Radial section rejected by planar contour method (meridional model)",
        1.0,
        if radial_err.is_err() { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));

    r.section(
        "Summary",
        format!(
            "The exact marching-squares contour shape-derivative ∂A_void/∂p = +∮(∂f/∂p)/|∇f| ds (the \
             void loop encloses the f>0 hole), evaluated on the baseline contour with a single \
             extraction, gives ∂A_throat/∂r_throat = {:.5} mm \
             (analytic 2π·4 = {:.5}, rel err {:.3} %) and matches the locked-grid central FD \
             ({:.5} mm) to {:.3} %. The inlet derivative ∂A_inlet/∂r_in = {:.5} mm matches analytic \
             2π·8 = {:.5}. The contour differentiation is exact (no re-extraction FD); ∂f/∂p is \
             sampled by central difference of the SDF at p±δ, consistent with the boundary-velocity \
             machinery. Radial sections use the meridional model and are excluded.",
            exact_throat, 2.0 * PI * 4.0,
            ((exact_throat - 2.0 * PI * 4.0) / (2.0 * PI * 4.0)).abs() * 100.0,
            fd_throat, ((exact_throat - fd_throat) / fd_throat).abs() * 100.0,
            exact_inlet, 2.0 * PI * 8.0,
        ),
    );
    r.section(
        "Limits",
        "The contour integral is the exact shape derivative of the continuum void area; the \
             marching-squares polygon discretizes the contour, so the result carries the baseline \
             slice resolution error (the same discretization the locked-grid FD uses). ∂f/∂p at the \
             contour midpoints is central-differenced (O(δ²)), matching the existing boundary-velocity \
             ∂d/∂p treatment — full forward parameter-AD through the SDF field IR is a further \
             extension. Planar x/y/z sections only; radial fill_* and the 3D-FEA-state↔1D fixed point \
             remain separate directions. One-sided targets are 0/1 indicators (the V56 convention).",
    );
    r.finish();
}
