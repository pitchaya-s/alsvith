use std::ops::Range;

use alsvith_local::config::Track;

#[derive(Clone, Copy)]
pub(super) struct Band {
    pub start: u16,
    pub size: u16,
}

pub(super) fn minimum(tracks: &[Track], content: &[u16], gap: u16) -> u64 {
    let cells: u64 = tracks
        .iter()
        .enumerate()
        .map(|(index, track)| u64::from(base(*track, content.get(index).copied().unwrap_or(0))))
        .sum();
    cells + u64::from(gap) * tracks.len().saturating_sub(1) as u64
}

fn base(track: Track, content: u16) -> u16 {
    if track.content() {
        content
    } else {
        track.minimum()
    }
}

pub(super) fn bands(
    tracks: &[Track],
    content: &[u16],
    available: u16,
    gap: u16,
) -> Option<Vec<Band>> {
    let remaining = u64::from(available).checked_sub(minimum(tracks, content, gap))?;
    let total_weight: u64 = tracks.iter().map(|track| u64::from(track.weight())).sum();
    let mut weight = 0;
    let mut distributed = 0;
    let mut offset = 0;
    let mut result = Vec::with_capacity(tracks.len());
    for (index, track) in tracks.iter().copied().enumerate() {
        weight += u64::from(track.weight());
        // Cumulative shares consume all the leftover cells with deterministic rounding.
        let share = (remaining * weight).checked_div(total_weight).unwrap_or(0);
        let size =
            u64::from(base(track, content.get(index).copied().unwrap_or(0))) + share - distributed;
        result.push(Band {
            start: offset as u16,
            size: size as u16,
        });
        distributed = share;
        offset += size + u64::from(gap);
    }
    Some(result)
}

pub(super) fn span(bands: &[Band], range: Range<usize>) -> Band {
    let first = bands[range.start];
    let last = bands[range.end - 1];
    Band {
        start: first.start,
        size: last.start + last.size - first.start,
    }
}
