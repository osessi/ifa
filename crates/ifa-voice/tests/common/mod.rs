//! Word error rate of the French fixtures (`spikes/s3-stt/wer.py`), shared by the owner tests.
#![allow(dead_code)]

const U: [&str; 17] = [
    "zéro", "un", "deux", "trois", "quatre", "cinq", "six", "sept", "huit", "neuf", "dix", "onze",
    "douze", "treize", "quatorze", "quinze", "seize",
];

/// French spelling of 0..=99 (the fixtures' numbers), as `spikes/s3-stt/wer.py` does.
pub fn spell(n: usize) -> String {
    let tens = [
        "",
        "",
        "vingt",
        "trente",
        "quarante",
        "cinquante",
        "soixante",
    ];
    match n {
        0..=16 => U[n].into(),
        17..=19 => format!("dix {}", U[n - 10]),
        20..=69 => match n % 10 {
            0 => tens[n / 10].into(),
            1 => format!("{} et un", tens[n / 10]),
            u => format!("{} {}", tens[n / 10], U[u]),
        },
        71 => "soixante et onze".into(),
        70..=79 => format!("soixante {}", spell(n - 60)),
        80 => "quatre vingt".into(),
        _ => format!("quatre vingt {}", spell(n - 80)),
    }
}

/// Words compared for the WER: lower case, punctuation, hyphens and apostrophes dropped,
/// digits spelled out (« 15h30 » → « quinze heures trente »).
pub fn norm(text: &str) -> Vec<String> {
    let mut out = String::new();
    let lower = text.to_lowercase();
    let mut chars = lower.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(d) = c.to_digit(10) {
            let mut n = d as usize;
            while let Some(d) = chars.peek().and_then(|c| c.to_digit(10)) {
                n = n * 10 + d as usize;
                chars.next();
            }
            out.push_str(&format!(" {} ", spell(n)));
            if chars.peek() == Some(&'h') {
                chars.next();
                out.push_str(" heures ");
            }
        } else if c.is_alphanumeric() {
            out.push(c);
        } else {
            out.push(' ');
        }
    }
    out.split_whitespace().map(String::from).collect()
}

pub fn edits(a: &[String], b: &[String]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, y) in b.iter().enumerate() {
            cur.push(
                (prev[j + 1] + 1)
                    .min(cur[j] + 1)
                    .min(prev[j] + usize::from(x != y)),
            );
        }
        prev = cur;
    }
    prev[b.len()]
}
