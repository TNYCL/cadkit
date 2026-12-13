//! Bounded, deterministic whole-path matching. No entity handles or nearest-neighbor ties.

use std::collections::{BTreeMap, BTreeSet};

use cadkit_certified::{MAX_EDGES, MAX_PATHS};

use crate::motion::{self, Budget, trace};
use crate::{Curve, Error, PathReport, Placement, Point2, Result, Status, at, at_mut, straight};

type Key = (u64, u64);

fn key(p: &Point2) -> Key {
    let bits = |x: f64| if x == 0. { 0 } else { x.to_bits() };
    (bits(p.x), bits(p.y))
}

fn endpoints(points: &[Point2]) -> Result<[Key; 2]> {
    match points {
        [a, .., b] => Ok([key(a), key(b)]),
        _ => Err(Error::Mapping),
    }
}

struct Track {
    members: Vec<usize>,
    points: Vec<Point2>,
    simple: Vec<Point2>,
}

impl Track {
    fn new(members: Vec<usize>, points: Vec<Point2>) -> Self {
        let simple = trace(&points);
        Self {
            members,
            points,
            simple,
        }
    }
}

fn chord(points: &[Point2]) -> Result<f64> {
    match points {
        [a, .., b] => Ok((b.x - a.x).hypot(b.y - a.y)),
        _ => Err(Error::Mapping),
    }
}

// İlk geçişte tam konum, ikinci geçişte köşe sayısı ve uçlar arası uzunlukla ele.
// Aralığı yalnız aday aramak için genişlet. Kabul daima tam koordinat tekrarı ister.
struct Index {
    by_start: BTreeMap<Key, Vec<usize>>,
    by_shape: BTreeMap<(usize, u64), Vec<usize>>,
    padding: f64,
}

impl Index {
    fn new(grid: &[Vec<Point2>], tracks: &[Track], anchored: bool) -> Result<Self> {
        let magnitude = grid
            .iter()
            .flatten()
            .chain(tracks.iter().flat_map(|t| &t.points))
            .map(|p| p.x.abs().max(p.y.abs()))
            .fold(0., f64::max);
        let mut result = Self {
            by_start: BTreeMap::new(),
            by_shape: BTreeMap::new(),
            padding: (magnitude * (64. * f64::EPSILON)).max(f64::MIN_POSITIVE),
        };
        for (i, t) in tracks.iter().enumerate() {
            if anchored {
                let [a, _] = endpoints(&t.points)?;
                result.by_start.entry(a).or_default().push(i);
            } else {
                let length = chord(&t.points)?.to_bits();
                result
                    .by_shape
                    .entry((t.simple.len(), length))
                    .or_default()
                    .push(i);
                if t.points.len() != t.simple.len() {
                    result
                        .by_shape
                        .entry((t.points.len(), length))
                        .or_default()
                        .push(i);
                }
            }
        }
        Ok(result)
    }

    fn candidates(&self, points: &[Point2], reduced: usize) -> Result<BTreeSet<usize>> {
        let mut result = BTreeSet::new();
        for k in endpoints(points)? {
            if let Some(bucket) = self.by_start.get(&k) {
                result.extend(bucket);
            }
        }
        let length = chord(points)?;
        let lo = (length - self.padding).max(0.).to_bits();
        let hi = (length + self.padding).to_bits();
        for n in [points.len(), reduced] {
            for (_, bucket) in self.by_shape.range((n, lo)..=(n, hi)) {
                result.extend(bucket);
            }
            if points.len() == reduced {
                break;
            }
        }
        Ok(result)
    }
}

fn tracks(
    edited: &[Curve],
    available: &[bool],
    can_join: &impl Fn(usize, usize) -> bool,
) -> Result<Vec<Track>> {
    let mut result = Vec::new();
    let mut joints: BTreeMap<Key, Vec<(usize, bool)>> = BTreeMap::new();
    let mut remaining = MAX_EDGES;
    for (i, curve) in edited.iter().enumerate() {
        let p = straight(curve, i)?;
        if p.len() < 2 {
            return Err(Error::InvalidEdit(i));
        }
        remaining = remaining
            .checked_sub(p.len() - 1)
            .ok_or(Error::Limit("edited edges"))?;
        if p.iter().any(|q| !q.x.is_finite() || !q.y.is_finite())
            || p.iter().zip(p.iter().skip(1)).any(|(a, b)| a == b)
        {
            return Err(Error::InvalidEdit(i));
        }
        let [a, b] = endpoints(p)?;
        joints.entry(a).or_default().push((i, true));
        joints.entry(b).or_default().push((i, false));
        if *at(available, i)? {
            result.push(Track::new(vec![i], p.to_vec()));
        }
    }
    // Yalnız tek giriş ve tek çıkışı olan düğümlerden geç. Dallarda ve halkalarda tahmin yapma.
    let mut next = BTreeMap::new();
    let mut incoming = BTreeSet::new();
    for neighbors in joints.values() {
        if let [(a, false), (b, true)] | [(b, true), (a, false)] = neighbors.as_slice()
            && a != b
            && *at(available, *a)?
            && *at(available, *b)?
            && can_join(*a, *b)
        {
            next.insert(*a, *b);
            incoming.insert(*b);
        }
    }
    for &first in next.keys().filter(|i| !incoming.contains(i)) {
        let mut members = vec![first];
        let mut points = straight(at(edited, first)?, first)?.to_vec();
        let mut current = first;
        while let Some(&to) = next.get(&current) {
            if members.len() >= edited.len() {
                return Err(Error::Mapping);
            }
            members.push(to);
            points.extend(straight(at(edited, to)?, to)?.iter().skip(1));
            current = to;
        }
        if points.first() != points.last() {
            result.push(Track::new(members, points));
        }
    }
    Ok(result)
}

#[derive(Clone, Copy)]
struct Choice {
    track: usize,
    placement: Placement,
    alternate: Option<Placement>,
    status: Status,
}

fn frame(m: Placement) -> Placement {
    Placement {
        reversed: false,
        ..m
    }
}

impl Choice {
    fn resolve(&self, source: &Curve, common: Option<Placement>) -> Option<Placement> {
        if self.status == Status::Ambiguous {
            return None;
        }
        let Some(other) = self.alternate else {
            return Some(self.placement);
        };
        if crate::scene::placed(source, self.placement) == crate::scene::placed(source, other) {
            return Some(self.placement);
        }
        // Simetrik bir iz iki farklı analitik eğriye karşılık gelebilir. Ancak diğer
        // tekil eşleşmeler aynı dönüşümde birleşiyorsa ortak çerçeveyi kullan.
        match (
            Some(frame(self.placement)) == common,
            Some(frame(other)) == common,
        ) {
            (true, false) => Some(self.placement),
            (false, true) => Some(other),
            _ => None,
        }
    }
}

fn candidate(
    grid: &[Point2],
    simple: &[Point2],
    track: &Track,
    anchored: bool,
    budget: &mut Budget,
) -> Result<Option<(Placement, Option<Placement>, Status)>> {
    budget.spend(grid.len() + track.points.len())?;
    for (before, after, reduced) in [
        (grid, track.points.as_slice(), false),
        (simple, track.simple.as_slice(), true),
    ] {
        if before.len() != after.len()
            || (reduced && grid.len() == simple.len() && track.points.len() == track.simple.len())
        {
            continue;
        }
        let mut ordered = before.to_vec();
        let mut found = None;
        for reversed in [false, true] {
            if reversed {
                ordered.reverse();
            }
            if let Some(placement) = motion::fit(&ordered, after, reversed, anchored, budget)? {
                if reduced && trace(&placement.placed(grid)) != track.simple {
                    continue;
                }
                if motion::ambiguous(placement, &ordered, after, budget)? {
                    return Ok(Some((placement, None, Status::Ambiguous)));
                }
                let status = if reduced || track.members.len() > 1 {
                    Status::Resegmented
                } else if placement.unchanged() {
                    Status::Restored
                } else {
                    Status::Transformed
                };
                if let Some((first, first_status)) = found {
                    return Ok(Some((first, Some(placement), first_status)));
                }
                found = Some((placement, status));
            }
        }
        if let Some((m, status)) = found {
            return Ok(Some((m, None, status)));
        }
    }
    Ok(None)
}

fn row(
    source: Option<usize>,
    edited: Vec<usize>,
    status: Status,
    placement: Option<Placement>,
) -> PathReport {
    PathReport {
        source,
        edited,
        status,
        placement,
        output: Vec::new(),
    }
}

struct Assignment {
    sources: Vec<bool>,
    edits: Vec<bool>,
    rows: Vec<PathReport>,
    budget: Budget,
}

impl Assignment {
    fn match_paths(
        &mut self,
        source: &[Curve],
        grid: &[Vec<Point2>],
        tracks: &[Track],
        anchored: bool,
    ) -> Result<()> {
        let index = Index::new(grid, tracks, anchored)?;
        let mut choices = vec![None; grid.len()];
        let mut owned = vec![0usize; grid.len()];
        let mut used = vec![0usize; self.edits.len()];
        for (i, points) in grid.iter().enumerate() {
            if !*at(&self.sources, i)? {
                continue;
            }
            let simple = trace(points);
            for t in index.candidates(points, simple.len())? {
                let track = at(tracks, t)?;
                if let Some((placement, alternate, status)) =
                    candidate(points, &simple, track, anchored, &mut self.budget)?
                {
                    *at_mut(&mut choices, i)? = Some(Choice {
                        track: t,
                        placement,
                        alternate,
                        status,
                    });
                    *at_mut(&mut owned, i)? += 1;
                    for &j in &track.members {
                        *at_mut(&mut used, j)? += 1;
                    }
                }
            }
        }
        // Bir nesne birden çok adayda yer alıyorsa hiçbirini açgözlü biçimde seçme.
        let mut common = None;
        let mut mixed = false;
        for (i, entry) in choices.iter_mut().enumerate() {
            let Some(choice) = *entry else { continue };
            let track = at(tracks, choice.track)?;
            if *at(&owned, i)? > 1 || track.members.iter().any(|&m| used.get(m) != Some(&1)) {
                *entry = None;
            } else if choice.alternate.is_none() && choice.status != Status::Ambiguous {
                let m = frame(choice.placement);
                mixed |= common.is_some_and(|other| other != m);
                common = Some(m);
            }
        }
        if mixed {
            common = None;
        }
        let mut taken = vec![false; self.edits.len()];
        for (i, entry) in choices.into_iter().enumerate() {
            if *at(&owned, i)? == 0 {
                continue;
            }
            *at_mut(&mut self.sources, i)? = false;
            if let Some(choice) = entry
                && let Some(placement) = choice.resolve(at(source, i)?, common)
            {
                let track = at(tracks, choice.track)?;
                for &j in &track.members {
                    *at_mut(&mut taken, j)? = true;
                }
                self.rows.push(row(
                    Some(i),
                    track.members.clone(),
                    choice.status,
                    Some(placement),
                ));
            } else {
                self.rows
                    .push(row(Some(i), Vec::new(), Status::Ambiguous, None));
            }
        }
        for (j, count) in used.into_iter().enumerate() {
            if count > 0 {
                *at_mut(&mut self.edits, j)? = false;
                if !*at(&taken, j)? {
                    self.rows.push(row(None, vec![j], Status::Ambiguous, None));
                }
            }
        }
        Ok(())
    }

    fn leftovers(mut self, grid: &[Vec<Point2>], edited: &[Curve]) -> Result<Vec<PathReport>> {
        // Ortak uçlar yalnız raporlama için kullanılır. Geometriye hiçbir etkisi yoktur.
        let mut originals = BTreeMap::<Key, Vec<usize>>::new();
        let mut edits = BTreeMap::<Key, Vec<usize>>::new();
        for (i, points) in grid.iter().enumerate() {
            if *at(&self.sources, i)? {
                for k in endpoints(points)? {
                    originals.entry(k).or_default().push(i);
                }
            }
        }
        for (i, curve) in edited.iter().enumerate() {
            if *at(&self.edits, i)? {
                for k in endpoints(straight(curve, i)?)? {
                    edits.entry(k).or_default().push(i);
                }
            }
        }
        let mut pairs = BTreeSet::new();
        let mut from = vec![0usize; grid.len()];
        let mut to = vec![0usize; edited.len()];
        for (k, indices) in originals {
            if let ([i], Some([j])) = (indices.as_slice(), edits.get(&k).map(Vec::as_slice))
                && pairs.insert((*i, *j))
            {
                *at_mut(&mut from, *i)? += 1;
                *at_mut(&mut to, *j)? += 1;
            }
        }
        for (i, j) in pairs {
            if *at(&from, i)? == 1 && *at(&to, j)? == 1 {
                self.rows
                    .push(row(Some(i), vec![j], Status::Modified, None));
                *at_mut(&mut self.sources, i)? = false;
                *at_mut(&mut self.edits, j)? = false;
            }
        }
        for (i, free) in self.sources.into_iter().enumerate() {
            if free {
                self.rows.push(row(Some(i), vec![], Status::Deleted, None));
            }
        }
        for (i, free) in self.edits.into_iter().enumerate() {
            if free {
                self.rows.push(row(None, vec![i], Status::Added, None));
            }
        }
        self.rows
            .sort_by_key(|r| (r.source.unwrap_or(usize::MAX), r.edited.first().copied()));
        Ok(self.rows)
    }
}

pub(crate) fn assign(
    source: &[Curve],
    grid: &[Vec<Point2>],
    edited: &[Curve],
    can_join: impl Fn(usize, usize) -> bool,
) -> Result<Vec<PathReport>> {
    if edited.len() > MAX_PATHS {
        return Err(Error::Limit("edited paths"));
    }
    let mut assignment = Assignment {
        sources: vec![true; grid.len()],
        edits: vec![true; edited.len()],
        rows: Vec::new(),
        budget: Budget::new(),
    };
    for anchored in [true, false] {
        let candidates = tracks(edited, &assignment.edits, &can_join)?;
        assignment.match_paths(source, grid, &candidates, anchored)?;
    }
    assignment.leftovers(grid, edited)
}
