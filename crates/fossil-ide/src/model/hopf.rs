//! **How likely a candidate is** — the score functions of `HoPF` (Jiang and Naumann, *Holistic
//! primary key and foreign key detection*, `JIIS` 54, 2020), §4, over the facts `fossil_profile`
//! keeps of a source: a candidate key is a unique column combination, a candidate reference an
//! inclusion dependency, and each is scored by the average of its features, every one in `0..=1`.
//! Nothing here decides: [`super::infer`] ranks by these and says what each rests on.

use fossil_profile::{BUCKETS, Inclusion, Profile};

use super::{Feature, spoken};

/// `HoPF`'s `n`, the length past which a key's values cost it (§4.1): "we choose n = 8,
/// reflecting typical choices of data types for primary keys".
const LENGTH: f64 = 8.0;

/// The words a key's name ends with (§4.1): "we choose 'id', 'key', 'nr', and 'no' as our
/// suffix set". A word, not a string's end: `piano` ends with `no` and names no key.
const SUFFIXES: [&str; 4] = ["id", "key", "nr", "no"];

/// The features a candidate key is scored by (§4.1), for the one column at `position` of its
/// source whose longest value is `length` long.
pub(super) fn key(column: &str, position: usize, length: Option<u64>) -> Vec<Feature> {
    #[allow(clippy::cast_precision_loss)] // a column's position and a value's length are small
    let (left, length) = (position as f64, length.unwrap_or(0) as f64);
    vec![
        // 1/|X|: one column, as every candidate the profile finds.
        Feature::new("cardinality", 1.0),
        Feature::new("length", 1.0 / (length - LENGTH).max(1.0)),
        // ½(1/(|left(X)|+1) + 1/(|between(X)|+1)), and one column has none between.
        Feature::new("position", f64::midpoint(1.0 / (left + 1.0), 1.0)),
        Feature::new("suffix", f64::from(u8::from(suffixed(column)))),
    ]
}

/// A name whose last word is one of [`SUFFIXES`].
pub(super) fn suffixed(column: &str) -> bool {
    spoken(column)
        .rsplit(' ')
        .next()
        .is_some_and(|w| SUFFIXES.contains(&w))
}

/// The features a candidate reference is scored by (§4.2): how alike its names are, and how
/// alike its values' spread is to its key's.
pub(super) fn reference(profile: &Profile, inclusion: &Inclusion) -> Vec<Feature> {
    let words = |source: &str, column: &str| -> Vec<String> {
        format!("{} {}", spoken(source), spoken(column))
            .split(' ')
            .filter(|w| !w.is_empty())
            .map(ToString::to_string)
            .collect()
    };
    let dependent = words(&inclusion.from.source, &inclusion.from.column);
    let referenced = words(&inclusion.to.source, &inclusion.to.column);
    vec![
        Feature::new("name", name(profile, &dependent, &referenced)),
        Feature::new("distribution", distribution(inclusion)),
    ]
}

/// The average of `features`: the score `HoPF` ranks by.
pub(super) fn score(features: &[Feature]) -> f64 {
    #[allow(clippy::cast_precision_loss)] // a handful of features
    let n = features.len().max(1) as f64;
    features.iter().map(|f| f.value).sum::<f64>() / n
}

/// `a` is no worse than `b` in any feature: the average's weights did not choose between them.
pub(super) fn dominates(a: &[Feature], b: &[Feature]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.value >= y.value)
}

/// The fuzzy similarity of Chaudhuri et al. (`SIGMOD` 2003) that `HoPF` takes for names (§4.2): each
/// word of the referenced side's source and column is matched to the most alike word of the
/// dependent side's not yet matched (one less its Levenshtein distance over the longer's
/// length), and the matches are averaged, each weighted by how rare its word is among every
/// name of the profile, `ln(1/f)`. Asymmetric, as the paper keeps it.
fn name(profile: &Profile, dependent: &[String], referenced: &[String]) -> f64 {
    let mut all: Vec<String> = Vec::new();
    for s in &profile.sources {
        all.extend(spoken(&s.binding).split(' ').map(ToString::to_string));
        for c in &s.descriptor.columns {
            all.extend(spoken(&c.name).split(' ').map(ToString::to_string));
        }
    }
    #[allow(clippy::cast_precision_loss)] // a profile's words
    let weight = |w: &str| {
        let f = all.iter().filter(|a| *a == w).count().max(1) as f64 / all.len().max(1) as f64;
        (1.0 / f).ln()
    };
    let mut free: Vec<&String> = dependent.iter().collect();
    let (mut sum, mut weights) = (0.0, 0.0);
    for r in referenced {
        let best = free
            .iter()
            .enumerate()
            .map(|(i, l)| (i, alike(l, r)))
            .max_by(|a, b| a.1.total_cmp(&b.1));
        let sim = best.map_or(0.0, |(i, sim)| {
            free.remove(i);
            sim
        });
        let w = weight(r);
        sum += sim * w;
        weights += w;
    }
    if weights > 0.0 { sum / weights } else { 0.0 }
}

/// One less the Levenshtein distance of `a` and `b` over the longer's length.
fn alike(a: &str, b: &str) -> f64 {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let longest = a.len().max(b.len());
    if longest == 0 {
        return 1.0;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (above + 1)
                .min(row[j] + 1)
                .min(diagonal + usize::from(ca != cb));
            diagonal = above;
        }
    }
    #[allow(clippy::cast_precision_loss)] // a word's length
    let d = row[b.len()] as f64 / longest as f64;
    1.0 - d
}

/// The Bhattacharyya coefficient `HoPF` measures a reference's spread by (§4.2): Σ √(pᵢ qᵢ) of the
/// dependent column's distinct values over [`BUCKETS`] equal shares of its key's values, and the
/// share each holds of the key's. `1` when the column is spread as its key is, near `0` when it
/// sits in one corner of it — `1…4` among a thousand ids.
fn distribution(inclusion: &Inclusion) -> f64 {
    let total: u64 = inclusion.histogram.iter().sum();
    if total == 0 || inclusion.referenced == 0 {
        return 0.0;
    }
    // `ntile` deals `referenced` values into the buckets in order, the first `referenced %
    // BUCKETS` one more than the rest; fewer values than buckets fill one each.
    let (values, shares) = (inclusion.referenced, BUCKETS as u64);
    #[allow(clippy::cast_precision_loss)] // counts of values
    inclusion
        .histogram
        .iter()
        .zip(0u64..)
        .map(|(&dependent, share)| {
            let held = values / shares + u64::from(share < values % shares);
            let p = dependent as f64 / total as f64;
            let q = held as f64 / values as f64;
            (p * q).sqrt()
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fossil_profile::ColumnRef;

    fn inclusion(values: u64, referenced: u64, histogram: Vec<u64>) -> Inclusion {
        let at = |s: &str| ColumnRef {
            source: s.into(),
            column: "c".into(),
        };
        Inclusion {
            from: at("a"),
            to: at("b"),
            values,
            referenced,
            span: values,
            histogram,
        }
    }

    #[test]
    fn a_column_spread_as_its_key_is_alike_and_one_in_a_corner_is_not() {
        let mut even = vec![50; BUCKETS];
        even[0] = 50;
        assert!((distribution(&inclusion(1000, 1000, even)) - 1.0).abs() < 1e-9);
        let mut corner = vec![0; BUCKETS];
        corner[0] = 4;
        let d = distribution(&inclusion(4, 1000, corner));
        assert!((d - (1.0f64 / 20.0).sqrt()).abs() < 1e-9, "{d}");
    }

    #[test]
    fn a_word_is_alike_by_its_edits() {
        assert!((alike("laureate", "laureates") - 8.0 / 9.0).abs() < 1e-9);
        assert!((alike("id", "id") - 1.0).abs() < 1e-9);
        assert!(alike("share", "id") < 0.3);
    }

    #[test]
    fn a_suffix_is_a_word() {
        assert!(suffixed("laureate_id"));
        assert!(suffixed("Id"));
        assert!(!suffixed("piano"));
        assert!(!suffixed("name"));
    }
}
