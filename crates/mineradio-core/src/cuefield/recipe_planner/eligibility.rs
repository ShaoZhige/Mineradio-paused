//! `recipe_planner` 的 `eligibility` 子模块（由原单文件按职责拆出；行为保持不变）。

use super::*;

use super::shared::{Assessment, Candidate, Scores};

pub(super) struct EligibilityContext<'a> {
    pub(super) assessment: &'a Assessment,
    pub(super) route: &'a str,
    pub(super) scores: &'a Scores,
    pub(super) severe_overlap_risk: bool,
    pub(super) section_tier: Option<&'a str>,
    pub(super) section_risks: &'a [String],
    pub(super) entry_type: Option<&'a str>,
    pub(super) recent_recipes: &'a [String],
    pub(super) source_duration: f64,
}

#[derive(Clone, Copy)]
pub(super) struct Eligibility {
    pub(super) eligible: bool,
    pub(super) reason: &'static str,
    pub(super) preference: f64,
}

pub(super) fn ineligible(reason: &'static str) -> Eligibility {
    Eligibility {
        eligible: false,
        reason,
        preference: 0.0,
    }
}

pub(super) fn eligible_with(preference: f64) -> Eligibility {
    Eligibility {
        eligible: true,
        reason: "",
        preference,
    }
}

pub(super) const EXIT_SAFE_TYPES: [&str; 4] =
    ["release", "phrase-boundary", "outro", "natural-tail"];
pub(super) const CLIMAX_TYPES: [&str; 3] = ["hook", "chorus", "drop"];

pub(super) fn recipe_eligibility(
    candidate: &Candidate,
    context: &EligibilityContext,
) -> Eligibility {
    let assessment = context.assessment;
    if !candidate.runway_available {
        return ineligible("insufficient B runway");
    }
    if context.route == "clean-boundary-handoff" && candidate.recipe != "clean-boundary-handoff" {
        return ineligible("clean route forbids foreground overlap");
    }
    match candidate.recipe {
        "clean-boundary-handoff" => {
            if context.route != "clean-boundary-handoff" {
                return ineligible("clean route is not selected");
            }
            let exit_type_lower = assessment.exit_type.to_lowercase();
            let clean_structure_boundary = assessment.exit_source == "structure"
                && assessment.exit_confidence >= 0.55
                && [
                    "cadence-boundary",
                    "post-hook-boundary",
                    "phrase-boundary",
                    "vocal-end-boundary",
                    "release",
                    "outro",
                    "natural-tail",
                ]
                .contains(&exit_type_lower.as_str());
            if !assessment.entry_trusted || !(assessment.exit_trusted || clean_structure_boundary) {
                return ineligible("entry or exit evidence is not trusted");
            }
            eligible_with(0.5)
        }
        "safety-long-blend" => ineligible("fallback only"),
        "intro-outro-long-blend" => {
            if !context.route.is_empty() && context.route != "structure-mix" {
                return ineligible("route requires shorter overlap");
            }
            if !assessment.entry_trusted {
                return ineligible("entry evidence is not trusted");
            }
            if !assessment.beat_grid_trusted {
                return ineligible("beat grid is not trusted");
            }
            if assessment.tempo.relative_tempo_delta > 0.08 {
                return ineligible("tempo delta exceeds long blend limit");
            }
            if assessment.overlap_class != "long" {
                return ineligible("long overlap is not available");
            }
            eligible_with(0.12)
        }
        "bass-eq-handoff" => {
            if context.route == "late-contrast-rise" || context.route == "terminal-rescue" {
                return ineligible("route requires a short protected handoff");
            }
            if !assessment.entry_trusted {
                return ineligible("entry evidence is not trusted");
            }
            if !assessment.beat_grid_trusted {
                return ineligible("beat grid is not trusted");
            }
            if assessment.tempo.relative_tempo_delta > 0.12 {
                return ineligible("tempo delta exceeds bass handoff limit");
            }
            if assessment.overlap_class == "short" {
                return ineligible("bass handoff needs medium runway");
            }
            eligible_with(if context.route == "late-contrast-release" {
                0.28
            } else {
                0.18
            })
        }
        "spectral-emergence" => {
            if context.route != "structure-mix" {
                return ineligible("route does not support a staged spectrum reveal");
            }
            if !assessment.entry_trusted || !assessment.exit_trusted {
                return ineligible("entry or exit evidence is not trusted");
            }
            if !EXIT_SAFE_TYPES.contains(&assessment.exit_type.as_str()) {
                return ineligible("exit is not a spectrum-safe release");
            }
            if !assessment.beat_grid_trusted
                || assessment.tempo.tempo_family_delta > 0.06
                || !assessment.tempo.tempo_lock_available
            {
                return ineligible("beat or tempo evidence is unsafe");
            }
            if !assessment.musical.musical_evidence
                || assessment.musical.musical_compatibility < 0.68
                || assessment.musical.key_compatibility < 0.58
            {
                return ineligible("musical commonality is not strong enough");
            }
            if context.scores.a_bass > 0.5 || context.scores.b_bass < 0.25 {
                return ineligible("low-first reveal would cause weak or stacked bass");
            }
            if context.severe_overlap_risk {
                return ineligible("vocal or style overlap is unsafe");
            }
            eligible_with(0.4)
        }
        "filtered-pickup" => {
            if !assessment.entry_trusted {
                return ineligible("entry evidence is not trusted");
            }
            if context.route == "terminal-rescue" || context.route == "late-contrast-release" {
                return ineligible("route does not support an energy pickup");
            }
            if !assessment.beat_grid_trusted {
                return ineligible("beat grid is not trusted");
            }
            if assessment.tempo.relative_tempo_delta > 0.1 {
                return ineligible("tempo delta exceeds filtered pickup limit");
            }
            let rising = context.route == "late-contrast-rise"
                || context.scores.b_energy > context.scores.a_energy + 0.08
                || context.scores.b_intro_aggression >= 0.58;
            if !rising {
                return ineligible("no controlled energy rise");
            }
            eligible_with(if context.route == "late-contrast-rise" {
                0.35
            } else {
                0.08
            })
        }
        "echo-out" => {
            let late_route = matches!(
                context.route,
                "late-contrast-rise" | "late-contrast-release" | "terminal-rescue"
            );
            if !late_route && !context.severe_overlap_risk {
                return ineligible("echo is reserved for difficult transitions");
            }
            let preference = if context.severe_overlap_risk {
                0.7
            } else if context.route == "late-contrast-release" {
                0.22
            } else {
                0.08
            };
            eligible_with(preference)
        }
        "source-loop-roll" => {
            if context.route != "structure-mix" && context.route != "late-contrast-release" {
                return ineligible("route does not support a loop roll");
            }
            if !assessment.entry_trusted || !assessment.exit_trusted {
                return ineligible("entry or exit evidence is not trusted");
            }
            if !EXIT_SAFE_TYPES.contains(&assessment.exit_type.as_str()) {
                return ineligible("exit is not a loop-safe phrase");
            }
            if !assessment.beat_grid_trusted {
                return ineligible("beat grid is not trusted");
            }
            if assessment.tempo.relative_tempo_delta > 0.08 {
                return ineligible("tempo delta exceeds loop roll limit");
            }
            if assessment.source_runway < 2.0 {
                return ineligible("source runway is too short for loop release");
            }
            if context.severe_overlap_risk {
                return ineligible("vocal or style overlap is unsafe");
            }
            eligible_with(0.16)
        }
        "hook-teaser" => {
            if context.route != "structure-mix" {
                return ineligible("route does not support a hook teaser");
            }
            if !assessment.entry_trusted
                || !context
                    .entry_type
                    .is_some_and(|entry_type| CLIMAX_TYPES.contains(&entry_type))
            {
                return ineligible("landing is not a trusted climax");
            }
            if !assessment.musical.musical_evidence
                || assessment.musical.musical_compatibility < 0.72
                || assessment.musical.melody_similarity < 0.55
            {
                return ineligible("musical evidence is not compatible enough");
            }
            if !assessment.beat_grid_trusted || assessment.tempo.relative_tempo_delta > 0.1 {
                return ineligible("beat or tempo evidence is unsafe");
            }
            if context.severe_overlap_risk {
                return ineligible("vocal or style overlap is unsafe");
            }
            eligible_with(0.18)
        }
        "harmonic-double-drop" => {
            if context.route != "structure-mix" || context.section_tier != Some("magic") {
                return ineligible("double drop requires a magic structure route");
            }
            if !assessment.entry_trusted
                || !context
                    .entry_type
                    .is_some_and(|entry_type| CLIMAX_TYPES.contains(&entry_type))
            {
                return ineligible("landing is not a trusted climax");
            }
            if !assessment.musical.musical_evidence
                || assessment.musical.musical_compatibility < 0.78
                || assessment.musical.key_compatibility < 0.72
            {
                return ineligible("harmonic match is not tight enough");
            }
            if !assessment.beat_grid_trusted
                || assessment.tempo.relative_tempo_delta > 0.06
                || context.scores.energy_score < 0.7
            {
                return ineligible("beat, tempo, or energy match is unsafe");
            }
            if context.severe_overlap_risk {
                return ineligible("vocal or style overlap is unsafe");
            }
            eligible_with(0.42)
        }
        "tease-roll-double-drop" => {
            if context
                .recent_recipes
                .iter()
                .any(|recipe| recipe == candidate.recipe)
            {
                return ineligible("impact recipe cooldown");
            }
            if context.route != "structure-mix" {
                return ineligible("route does not support the impact recipe");
            }
            if context
                .section_risks
                .iter()
                .any(|risk| risk == "directionality mismatch")
            {
                return ineligible("outgoing phrase direction is not loop-safe");
            }
            if assessment.entry_source == "fallback"
                || context.entry_type.is_none()
                || !context
                    .entry_type
                    .is_some_and(|entry_type| CLIMAX_TYPES.contains(&entry_type))
                || assessment.entry_confidence < 0.78
            {
                return ineligible("landing is not a trusted climax");
            }
            if !assessment.exit_trusted {
                return ineligible("entry or exit evidence is not trusted");
            }
            if !EXIT_SAFE_TYPES.contains(&assessment.exit_type.as_str()) {
                return ineligible("exit is not a loop-safe phrase");
            }
            if !assessment.beat_grid_trusted || assessment.tempo.relative_tempo_delta > 0.06 {
                return ineligible("beat or tempo evidence is unsafe");
            }
            let musical_clash = assessment
                .musical
                .musical_risks
                .iter()
                .filter_map(Value::as_str)
                .any(|risk| risk == "harmonic-clash" || risk == "melody-contour-contrast");
            if !assessment.musical.musical_evidence
                || assessment.musical.musical_compatibility < 0.72
                || musical_clash
            {
                return ineligible("musical evidence is not compatible enough");
            }
            let four_beat_duration = 240.0 / max(assessment.tempo.bpm_a, 1.0);
            let source_exit = candidate.anchors.a_exit;
            let source_start = source_exit - four_beat_duration;
            if !source_start.is_finite()
                || source_start < 0.0
                || source_exit > context.source_duration
            {
                return ineligible("source runway is too short for four beats");
            }
            if context.severe_overlap_risk {
                return ineligible("vocal or style overlap is unsafe");
            }
            eligible_with(0.56)
        }
        "quick-safe-fade" => eligible_with(0.04),
        _ => ineligible("unsupported recipe"),
    }
}

// ===== 序列化 =====
