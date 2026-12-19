//! `recipe_planner` 的 `anchors` 子模块（由原单文件按职责拆出；行为保持不变）。

use super::*;

use super::measurement::{
    bar_length, density_at, first_candidate, nearest_candidate, nearest_downbeat_offset, texture_at,
};
use super::shared::{abs, clamp01, n0, nn, num_cmp, prop, r3, Anchors, Scores, Tempo, EMPTY};

pub(super) fn pick_anchors(from: &Value, to: &Value, opts: &Value) -> Anchors {
    let section_choice = opts.get("sectionChoice");
    let from_cue = from.get("cuePoints");
    let to_cue = to.get("cuePoints");
    let hook = first_candidate(to, |candidate| {
        candidate.get("role").and_then(Value::as_str) == Some("entry")
            && matches!(
                candidate.get("type").and_then(Value::as_str),
                Some("hook") | Some("chorus")
            )
    });
    let intro = first_candidate(to, |candidate| {
        candidate.get("role").and_then(Value::as_str) == Some("entry")
            && candidate.get("type").and_then(Value::as_str) == Some("intro")
    });
    let a_exit_fallback = to_number_opt(
        prop(from_cue, "outroStart"),
        max(0.0, nn(from.get("duration")) - 16.0),
    );
    // JS 侧是 `toNumber(sectionChoice.exit && sectionChoice.exit.time, fallback)`：
    // `exit` 为 `null` 时 `null && ...` 得到 `null`，`Number(null) === 0`；
    // 只有属性缺失（undefined）才走 fallback。原实现用 and_then 把两者折成 None，
    // 会把 `null` 误当 undefined，进而把 bassScore 等诊断算到别的锚点上。
    let a_exit = r3(match prop(section_choice, "exit") {
        Some(Value::Null) => 0.0,
        exit => to_number_opt(exit.and_then(|exit| exit.get("time")), a_exit_fallback),
    });
    let b_intro_fallback = to_number_opt(prop(to_cue, "introStart"), 0.0);
    // `firstCandidate` 找不到时返回 `null`：`null && intro.time` 是 `null` → 0。
    let b_intro = r3(match intro {
        Some(intro) => to_number_opt(intro.get("time"), b_intro_fallback),
        None => 0.0,
    });
    let section_entry = prop(section_choice, "entry");
    let hook_fallback = to_number_opt(prop(to_cue, "firstStrongDownbeat"), b_intro);
    // 同理 `toNumber(hook && hook.time, fallback)`：`hook` 为 `null` → 0。
    let hook_time = match hook {
        Some(hook) => to_number_opt(hook.get("time"), hook_fallback),
        None => 0.0,
    };
    let b_anchor_fallback =
        to_number_opt(section_entry.and_then(|entry| entry.get("time")), hook_time);
    // `toNumber(sectionEntry.resolvesTo && resolvesTo.time, fallback)`：
    // resolvesTo 为 `null` → 0，缺失 → fallback，`time: null` → 0。
    let b_anchor = r3(
        match section_entry.and_then(|entry| entry.get("resolvesTo")) {
            None => b_anchor_fallback,
            Some(Value::Null) => 0.0,
            Some(resolves_to) => to_number_opt(resolves_to.get("time"), b_anchor_fallback),
        },
    );
    let b_start = r3(max(0.0, min(b_intro, b_anchor)));
    let bar = bar_length(from);
    let a_downbeat_offset = nearest_downbeat_offset(from, a_exit);
    let b_downbeat_offset = nearest_downbeat_offset(to, b_anchor);
    let measured_offsets: Vec<f64> = [a_downbeat_offset, b_downbeat_offset]
        .into_iter()
        .filter(|value| value.is_finite())
        .collect();
    Anchors {
        a_exit,
        b_start,
        b_anchor,
        bar_length: bar,
        a_downbeat_offset,
        b_downbeat_offset,
        downbeat_offset: if measured_offsets.len() == 2 {
            f64::max(measured_offsets[0], measured_offsets[1])
        } else {
            f64::NAN
        },
        b_impact_offset: None,
    }
}

pub(super) fn tempo_family_assessment(
    first_bpm: Option<&Value>,
    second_bpm: Option<&Value>,
) -> Tempo {
    let bpm_a = max(0.0, n0(first_bpm));
    let bpm_b = max(0.0, n0(second_bpm));
    if bpm_a.partial_cmp(&0.0) != Some(Ordering::Greater)
        || bpm_b.partial_cmp(&0.0) != Some(Ordering::Greater)
    {
        return Tempo {
            bpm_a,
            bpm_b,
            normalized_bpm_b: bpm_b,
            tempo_scale: 1.0,
            tempo_family_delta: 1.0,
            passive_tempo_delta: 1.0,
            relative_tempo_delta: 1.0,
            target_playback_rate: 1.0,
            tempo_lock_available: false,
        };
    }
    let mut matches: Vec<(f64, f64, f64)> = [1.0, 0.5, 2.0]
        .into_iter()
        .map(|scale| {
            let normalized = bpm_b * scale;
            (
                scale,
                normalized,
                abs(bpm_a - normalized) / max(bpm_a, normalized),
            )
        })
        .collect();
    matches.sort_by(|a, b| num_cmp(a.2, b.2).then(num_cmp(abs(1.0 - a.0), abs(1.0 - b.0))));
    let (scale, normalized_bpm_b, delta) = matches[0];
    let requested_rate = bpm_a / max(normalized_bpm_b, 1.0);
    let tempo_lock_available = (0.94..=1.06).contains(&requested_rate);
    let target_playback_rate = if tempo_lock_available {
        r3(requested_rate)
    } else {
        1.0
    };
    let direct_tempo_delta = abs(bpm_a - bpm_b) / max(bpm_a, bpm_b);
    let passive_tempo_delta = if scale == 1.0 || abs(target_playback_rate - 1.0) <= 0.001 {
        delta
    } else {
        direct_tempo_delta
    };
    Tempo {
        bpm_a,
        bpm_b,
        normalized_bpm_b: r3(normalized_bpm_b),
        tempo_scale: scale,
        tempo_family_delta: r3(delta),
        passive_tempo_delta: r3(passive_tempo_delta),
        relative_tempo_delta: r3(passive_tempo_delta),
        target_playback_rate,
        tempo_lock_available,
    }
}

pub(super) fn common_scores(from: &Value, to: &Value, anchors: &Anchors) -> Scores {
    let from_windows = from.get("windows");
    let to_windows = to.get("windows");
    let a_energy = density_at(
        &and_prop_opt(from_windows, "energy")
            .cloned()
            .unwrap_or(EMPTY),
        anchors.a_exit,
    );
    let b_energy = density_at(
        &and_prop_opt(to_windows, "energy").cloned().unwrap_or(EMPTY),
        anchors.b_anchor,
    );
    let a_bass = density_at(
        &and_prop_opt(from_windows, "bass").cloned().unwrap_or(EMPTY),
        anchors.a_exit,
    );
    let b_bass = density_at(
        &and_prop_opt(to_windows, "bass").cloned().unwrap_or(EMPTY),
        anchors.b_start,
    );
    let tempo = tempo_family_assessment(from.get("bpm"), to.get("bpm"));
    let bpm_diff = if tempo.passive_tempo_delta == tempo.tempo_family_delta {
        abs(tempo.bpm_a - tempo.normalized_bpm_b)
    } else {
        abs(tempo.bpm_a - tempo.bpm_b)
    };
    let beat_score = if anchors.downbeat_offset.is_finite() {
        1.0 - min(
            1.0,
            anchors.downbeat_offset / max(anchors.bar_length / 2.0, 0.001),
        )
    } else {
        0.5
    };
    let energy_score = 1.0 - min(1.0, abs(a_energy - b_energy) / 0.65);
    let bass_score = 1.0 - min(1.0, max(0.0, a_bass + b_bass - 0.88) / 0.7);
    let bpm_score = 1.0 - min(1.0, bpm_diff / 18.0);
    let outro_texture = texture_at(from, anchors.a_exit, nn(from.get("duration")) + 0.001);
    let intro_texture = texture_at(to, anchors.b_start, anchors.b_start + 12.0);
    let exit_candidate = nearest_candidate(from, "exit", anchors.a_exit);
    let outro_length_score = clamp01((n0(from.get("duration")) - anchors.a_exit) / 16.0);
    let outro_confidence = clamp01(n0(
        exit_candidate.and_then(|candidate| candidate.get("confidence"))
    ));
    let outro_completeness = clamp01(
        outro_length_score * 0.45 + outro_confidence * 0.35 + (1.0 - outro_texture.energy) * 0.2,
    );
    let b_intro_aggression =
        clamp01(intro_texture.energy * 0.55 + intro_texture.low * 0.25 + intro_texture.snap * 0.2);
    let style_texture_distance = clamp01(
        average(&[
            abs(outro_texture.energy - intro_texture.energy),
            abs(outro_texture.low - intro_texture.low),
            abs(outro_texture.body - intro_texture.body),
            abs(outro_texture.snap - intro_texture.snap),
        ]) / 0.7,
    );
    Scores {
        a_energy,
        b_energy,
        a_bass,
        b_bass,
        beat_score,
        energy_score,
        bass_score,
        bpm_score,
        outro_completeness,
        b_intro_aggression,
        style_texture_distance,
    }
}

// ===== 候选构造 =====
