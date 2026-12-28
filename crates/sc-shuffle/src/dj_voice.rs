use std::collections::VecDeque;

use rand::Rng;
use sc_model::{DjArchetype, DjVoiceId, Track};

const KEEP_ACRONYMS: &[&str] = &[
    "DJ", "MC", "UK", "US", "USA", "LA", "NYC", "VIP", "EP", "LP", "BPM", "DNB", "UKG", "EDM",
    "USB", "NRG", "SOS", "ID", "II", "III", "IV",
];

const VALID_ONSET_CLUSTERS: &[&str] = &[
    "b", "c", "d", "f", "g", "h", "j", "k", "l", "m", "n", "p", "q", "r", "s", "t", "v", "w", "x",
    "y", "z", "bl", "br", "ch", "cl", "cr", "cz", "dj", "dr", "dw", "fl", "fr", "gh", "gl", "gn",
    "gr", "gw", "kh", "kl", "kn", "kr", "kw", "ll", "mc", "ph", "pl", "pr", "ps", "qu", "rh", "sc",
    "sh", "sk", "sl", "sm", "sn", "sp", "sq", "st", "sw", "th", "tr", "ts", "tw", "vl", "vr", "wh",
    "wr", "zh", "chr", "sch", "scr", "shr", "skw", "spl", "spr", "str", "thr", "thw",
];

const LEET_WORDS: &[(&str, &str)] = &[
    ("lxst", "Lost"),
    ("cxntury", "Century"),
    ("blvck", "Black"),
    ("svdden", "Sudden"),
    ("ghxst", "Ghost"),
    ("phxnk", "Phonk"),
    ("trvp", "Trap"),
    ("wrld", "World"),
    ("shdw", "Shadow"),
    ("nght", "Night"),
    ("drk", "Dark"),
    ("kng", "King"),
    ("mnd", "Mind"),
    ("vpr", "Vapor"),
    ("luv", "Love"),
    ("hxrt", "Heart"),
    ("sxul", "Soul"),
    ("deadmau5", "Deadmouse"),
    ("6lack", "Black"),
];

const RECENT_KEYS_LIMIT: usize = 18;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DjDaypart {
    Morning,
    Afternoon,
    Evening,
    Night,
}

impl DjDaypart {
    pub fn from_hour(hour_0_to_23: u8) -> Self {
        match hour_0_to_23 % 24 {
            5..=11 => DjDaypart::Morning,
            12..=16 => DjDaypart::Afternoon,
            17..=21 => DjDaypart::Evening,
            _ => DjDaypart::Night,
        }
    }

    pub const fn lead_greeting(self, host_name: &str) -> &'static str {
        let _ = host_name;
        match self {
            DjDaypart::Morning => "Good morning",
            DjDaypart::Afternoon => "Good afternoon",
            DjDaypart::Evening => "Good evening",
            DjDaypart::Night => "Hey",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DjAnnounceReason {
    ColdOpen,
    SetTransition,
    VibeSwitch,
    SkipRecalibrate,
    DiscoveryExpand,
    VoicePreview,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DjScriptLine {
    pub speech_text: String,
    pub subtitle: String,
}

struct ScriptTemplate {
    key: &'static str,
    speech: String,
    subtitle: String,
}

#[derive(Debug, Default)]
pub struct DjScriptGenerator {
    recent_keys: VecDeque<&'static str>,
}

impl DjScriptGenerator {
    pub fn new() -> Self {
        Self {
            recent_keys: VecDeque::with_capacity(RECENT_KEYS_LIMIT),
        }
    }

    pub fn build_line(
        &mut self,
        reason: DjAnnounceReason,
        archetype: DjArchetype,
        voice: DjVoiceId,
        track: Option<&Track>,
        hour_0_to_23: u8,
    ) -> DjScriptLine {
        let daypart = DjDaypart::from_hour(hour_0_to_23);
        let host = voice.host_name();
        let lead = format!("{}, {host} here.", daypart.lead_greeting(host));

        let raw_artist = track.map(Track::artist_name).unwrap_or("");
        let raw_title = track.map(|t| t.title.as_str()).unwrap_or("");
        let artist_speech = clean_artist_for_dj_speech(raw_artist);
        let title_speech = if raw_title.trim().is_empty() {
            "this cut".to_string()
        } else {
            clean_title_for_dj_speech(raw_title, raw_artist)
        };

        let pair_comma = match &artist_speech {
            Some(a) => format!("{a}, {title_speech}"),
            None => title_speech.clone(),
        };
        let pair_with = match &artist_speech {
            Some(a) => format!("{a} with {title_speech}"),
            None => title_speech.clone(),
        };
        let pair_on = match &artist_speech {
            Some(a) => format!("{a} on {title_speech}"),
            None => title_speech.clone(),
        };
        let lead_target = artist_speech.clone().unwrap_or_else(|| title_speech.clone());

        let artist_vis = if raw_artist.trim().is_empty()
            || raw_artist.trim() == "—"
            || raw_artist.trim().eq_ignore_ascii_case("unknown")
        {
            "Unknown Artist"
        } else {
            raw_artist.trim()
        };
        let title_vis = if raw_title.trim().is_empty() {
            "Untitled"
        } else {
            raw_title.trim()
        };

        let lane = match archetype {
            DjArchetype::Warmup => "a smooth warmup groove",
            DjArchetype::PeakEnergy => "a high-energy run",
            DjArchetype::DeepFlow => "a deep, locked-in flow",
            DjArchetype::Discovery => "some fresh SoundCloud finds",
        };

        let templates: Vec<ScriptTemplate> = match reason {
            DjAnnounceReason::VoicePreview => vec![
                ScriptTemplate {
                    key: "preview-1",
                    speech: format!("{lead} Ready to keep your queue flowing whenever you need me."),
                    subtitle: format!("{host} is ready on deck."),
                },
                ScriptTemplate {
                    key: "preview-2",
                    speech: format!("{lead} I'll handle the transitions and keep the energy smooth."),
                    subtitle: format!("{host} · live voice preview."),
                },
                ScriptTemplate {
                    key: "preview-3",
                    speech: format!("{lead} Soundcheck sounds crisp. Let's spin something good."),
                    subtitle: format!("{host} soundcheck complete."),
                },
            ],
            DjAnnounceReason::ColdOpen => {
                if track.is_some() {
                    vec![
                        ScriptTemplate {
                            key: "open-1",
                            speech: format!("{lead} Kicking off your session with {pair_comma}."),
                            subtitle: format!("{host} opening with {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "open-2",
                            speech: format!("{lead} Starting your set off with {pair_on}."),
                            subtitle: format!("Opening set · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "open-3",
                            speech: format!("{lead} Let's get your session rolling with {pair_with}."),
                            subtitle: format!("Session live · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "open-4",
                            speech: format!("{lead} Locking into {lane}, starting with {pair_comma}."),
                            subtitle: format!("Opening {lane} · {artist_vis} — \"{title_vis}\"."),
                        },
                    ]
                } else {
                    vec![ScriptTemplate {
                        key: "open-empty",
                        speech: format!("{lead} True DJ is live. Hit play whenever you're ready."),
                        subtitle: format!("{host} is ready. Hit play to start."),
                    }]
                }
            }
            DjAnnounceReason::SkipRecalibrate => vec![
                ScriptTemplate {
                    key: "recal-1",
                    speech: format!("Got you, not feeling that wave right now. Let's switch lanes with {pair_comma}."),
                    subtitle: format!("Pivoting the vibe · {artist_vis} — \"{title_vis}\"."),
                },
                ScriptTemplate {
                    key: "recal-2",
                    speech: format!("Alright, let's pivot away from that and lock into something better. Here's {pair_with}."),
                    subtitle: format!("Recalibrating your set · {artist_vis} — \"{title_vis}\"."),
                },
                ScriptTemplate {
                    key: "recal-3",
                    speech: format!("Sounds like you want a different energy, so I'm flipping the set. Starting off with {lead_target}."),
                    subtitle: format!("Switching gears · starting with {artist_vis}."),
                },
            ],
            DjAnnounceReason::VibeSwitch => vec![
                ScriptTemplate {
                    key: "switch-1",
                    speech: format!("Alright, switching up the vibe. Moving into {lane}, starting with {pair_on}."),
                    subtitle: format!("Switching up the vibe · {lane}."),
                },
                ScriptTemplate {
                    key: "switch-2",
                    speech: format!("Let's take this somewhere else. Pulling up {lane}, kicking off with {lead_target}."),
                    subtitle: format!("New chapter · {lane} led by {artist_vis}."),
                },
                ScriptTemplate {
                    key: "switch-3",
                    speech: format!("New vibe coming right up. Here's {pair_with} to set the tone."),
                    subtitle: format!("Fresh direction · {artist_vis} — \"{title_vis}\"."),
                },
            ],
            DjAnnounceReason::DiscoveryExpand => vec![
                ScriptTemplate {
                    key: "disc-1",
                    speech: format!("I dug into SoundCloud to pull a few fresh tracks into your queue. Up soon, {pair_comma}."),
                    subtitle: format!("Discovery expanded · {artist_vis} — \"{title_vis}\"."),
                },
                ScriptTemplate {
                    key: "disc-2",
                    speech: format!("Adding a few fresh finds that fit your lane. Keep an ear out for {pair_on}."),
                    subtitle: "Related tracks added to your queue.".to_string(),
                },
                ScriptTemplate {
                    key: "disc-3",
                    speech: format!("Switching into discovery mode with something new in the mix. Here's {lead_target}."),
                    subtitle: format!("Fresh cuts lined up · {artist_vis}."),
                },
            ],
            DjAnnounceReason::SetTransition => match archetype {
                DjArchetype::Warmup => vec![
                    ScriptTemplate {
                        key: "trans-warm-1",
                        speech: format!("Easing things forward smoothly. Next up, {pair_comma}."),
                        subtitle: format!("Warmup flow · {artist_vis} — \"{title_vis}\"."),
                    },
                    ScriptTemplate {
                        key: "trans-warm-2",
                        speech: format!("Keeping the tempo warm and steady with {pair_with}."),
                        subtitle: format!("Next up · {artist_vis} — \"{title_vis}\"."),
                    },
                    ScriptTemplate {
                        key: "trans-warm-3",
                        speech: format!("Let's let this next pocket breathe a little. Here's {pair_on}."),
                        subtitle: format!("Warmup pocket · {artist_vis}."),
                    },
                ],
                DjArchetype::PeakEnergy => vec![
                    ScriptTemplate {
                        key: "trans-peak-1",
                        speech: format!("Turning the energy up a notch. Here's {pair_with}."),
                        subtitle: format!("Peak energy · {artist_vis} — \"{title_vis}\"."),
                    },
                    ScriptTemplate {
                        key: "trans-peak-2",
                        speech: format!("Keeping the momentum moving forward with {lead_target}."),
                        subtitle: format!("Up-tempo momentum · {artist_vis}."),
                    },
                    ScriptTemplate {
                        key: "trans-peak-3",
                        speech: format!("Pushing into higher gear now. Kicking off with {pair_on}."),
                        subtitle: format!("Peak push · {artist_vis} — \"{title_vis}\"."),
                    },
                ],
                DjArchetype::DeepFlow => vec![
                    ScriptTemplate {
                        key: "trans-deep-1",
                        speech: format!("Staying locked into the flow. Next up, {pair_comma}."),
                        subtitle: format!("Deep flow · {artist_vis} — \"{title_vis}\"."),
                    },
                    ScriptTemplate {
                        key: "trans-deep-2",
                        speech: format!("Smooth handoff into the next run with {pair_with}."),
                        subtitle: format!("Next up · {artist_vis} — \"{title_vis}\"."),
                    },
                    ScriptTemplate {
                        key: "trans-deep-3",
                        speech: format!("Keeping the room steady and rolling right into {lead_target}."),
                        subtitle: format!("Locked groove · {artist_vis}."),
                    },
                ],
                DjArchetype::Discovery => vec![
                    ScriptTemplate {
                        key: "trans-disc-1",
                        speech: format!("Here's something fresh to keep the mix moving. Check out {pair_on}."),
                        subtitle: format!("Discovery run · {artist_vis} — \"{title_vis}\"."),
                    },
                    ScriptTemplate {
                        key: "trans-disc-2",
                        speech: format!("Pulling another turn in the mix, led by {pair_comma}."),
                        subtitle: format!("Fresh pick · {artist_vis} — \"{title_vis}\"."),
                    },
                    ScriptTemplate {
                        key: "trans-disc-3",
                        speech: format!("Mixing up the lane right here with {pair_with}."),
                        subtitle: format!("Next discovery · {artist_vis}."),
                    },
                ],
            },
        };

        let fresh: Vec<usize> = templates
            .iter()
            .enumerate()
            .filter(|(_, t)| !self.recent_keys.contains(&t.key))
            .map(|(i, _)| i)
            .collect();
        let mut rng = rand::rng();
        let chosen_idx = if !fresh.is_empty() {
            fresh[rng.random_range(0..fresh.len())]
        } else {
            rng.random_range(0..templates.len())
        };
        let chosen = &templates[chosen_idx];
        self.recent_keys.push_back(chosen.key);
        while self.recent_keys.len() > RECENT_KEYS_LIMIT {
            self.recent_keys.pop_front();
        }

        DjScriptLine {
            speech_text: normalize_for_speech(&chosen.speech),
            subtitle: sanitize_subtitle(&chosen.subtitle),
        }
    }
}

pub fn clean_artist_for_dj_speech(raw_artist: &str) -> Option<String> {
    let mut s = raw_artist.trim().to_string();
    if s.is_empty()
        || s == "—"
        || s.eq_ignore_ascii_case("unknown")
        || s.eq_ignore_ascii_case("unknown artist")
    {
        return None;
    }

    s = strip_urls(&s);
    s = strip_emojis(&s);
    s = strip_at_handles(&s);
    s = strip_noise_brackets(
        &s,
        &[
            "official",
            "records",
            "music",
            "collective",
            "free",
            "dl",
            "soundcloud",
            "exclusive",
        ],
    );
    s = replace_phrase_ci(&s, "feat.", "featuring");
    s = replace_word_ci(&s, "feat", "featuring");
    s = replace_phrase_ci(&s, "ft.", "featuring");
    s = replace_word_ci(&s, "ft", "featuring");
    s = replace_phrase_ci(&s, "w/", "with");
    s = s.replace('&', " and ");
    s = s.replace(['_', '|'], " ");
    s = normalize_handle_tokens(&s);
    s = normalize_speech_casing(&s);
    s = collapse_ws(&s);

    if s.chars().count() > 42 {
        s = truncate_on_word(&s, 42);
    }
    if s.is_empty()
        || s.eq_ignore_ascii_case("unknown")
        || s.eq_ignore_ascii_case("unknown artist")
        || !is_artist_pronounceable(&s)
    {
        return None;
    }
    Some(s)
}

pub fn clean_title_for_dj_speech(raw_title: &str, raw_artist: &str) -> String {
    let mut s = raw_title.trim().to_string();
    if s.is_empty() || s == "—" {
        return "this cut".to_string();
    }

    s = strip_urls(&s);
    s = strip_emojis(&s);
    s = strip_leading_track_num(&s);
    s = strip_bpm_and_key_brackets(&s);
    s = strip_noise_brackets(
        &s,
        &[
            "prod",
            "free",
            "dl",
            "download",
            "official",
            "premiere",
            "out now",
            "buy",
            "link",
            "lyric",
            "video",
            "audio",
            "hq",
            "hd",
            "stream",
            "visualizer",
            "kbps",
            "out on spotify",
        ],
    );
    s = strip_unbracketed_free_dl(&s);
    s = strip_hashtags(&s);
    s = strip_at_handles(&s);
    s = strip_prod_by_tail(&s);
    s = strip_audio_extensions(s.trim());

    let artist_trim = raw_artist.trim();
    if !artist_trim.is_empty()
        && artist_trim != "—"
        && !artist_trim.eq_ignore_ascii_case("unknown")
    {
        s = strip_leading_artist_prefix(&s, artist_trim);
    }

    s = replace_phrase_ci(&s, "feat.", "featuring");
    s = replace_word_ci(&s, "feat", "featuring");
    s = replace_phrase_ci(&s, "ft.", "featuring");
    s = replace_word_ci(&s, "ft", "featuring");
    s = replace_phrase_ci(&s, "w/", "with");
    s = s.replace('&', " and ");
    s = s.replace(['_', '*', '~', '|'], " ");
    s = collapse_ws(&s);
    s = s
        .trim_end_matches(|c: char| matches!(c, '-' | '–' | '—' | ':' | ','))
        .trim()
        .to_string();
    s = normalize_speech_casing(&s);

    if s.chars().count() > 52 {
        if let Some((head, _)) = s
            .split_once(" - ")
            .or_else(|| s.split_once(" – "))
            .or_else(|| s.split_once(" — "))
            .or_else(|| s.split_once(" ("))
            && head.chars().count() >= 4
        {
            s = head.trim().to_string();
        } else {
            s = truncate_on_word(&s, 52);
        }
    }

    if s.is_empty() {
        "this cut".to_string()
    } else {
        s
    }
}

pub fn normalize_for_speech(raw: &str) -> String {
    let stripped = strip_emojis(raw);
    let mut s = stripped
        .replace(['\u{2018}', '\u{2019}'], "'")
        .replace(['"', '\u{201c}', '\u{201d}'], "")
        .replace(" — ", ", ")
        .replace('—', ", ")
        .replace('&', " and ")
        .replace('+', " plus ")
        .replace('%', " percent ");
    s = replace_phrase_ci(&s, "Dr.", "Doctor");
    s = replace_phrase_ci(&s, "Mr.", "Mister");
    s = replace_phrase_ci(&s, "Ms.", "Miss");
    s = replace_phrase_ci(&s, "feat.", "featuring");
    s = replace_phrase_ci(&s, "ft.", "featuring");
    s = replace_years_spoken(&s);
    collapse_ws(&s)
}

fn spoken_year(y: u32) -> String {
    const UNITS: [&str; 20] = [
        "oh", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
        "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen",
        "nineteen",
    ];
    const DECADES: [&str; 10] = [
        "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    if y == 2000 {
        return "two thousand".to_string();
    }
    if (2001..2010).contains(&y) {
        return format!("two thousand {}", UNITS[(y - 2000) as usize]);
    }
    let hi = y / 100;
    let lo = y % 100;
    let hi_str = match hi {
        19 => "nineteen".to_string(),
        20 => "twenty".to_string(),
        _ => hi.to_string(),
    };
    let lo_str = if lo == 0 {
        "hundred".to_string()
    } else if lo < 10 {
        format!("oh {}", UNITS[lo as usize])
    } else if lo < 20 {
        UNITS[lo as usize].to_string()
    } else {
        let d = DECADES[(lo / 10) as usize];
        let u = lo % 10;
        if u == 0 {
            d.to_string()
        } else {
            format!("{d} {}", UNITS[u as usize])
        }
    };
    format!("{hi_str} {lo_str}")
}

fn replace_years_spoken(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() + 16);
    let mut i = 0usize;
    while i < bytes.len() {
        if i + 4 <= bytes.len() {
            let prev_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            let next_ok = i + 4 == bytes.len() || !bytes[i + 4].is_ascii_alphanumeric();
            if prev_ok
                && next_ok
                && bytes[i..i + 4].iter().all(|b| b.is_ascii_digit())
                && let Ok(year) = input[i..i + 4].parse::<u32>()
                && (1960..=2039).contains(&year)
            {
                out.push_str(&spoken_year(year));
                i += 4;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn normalize_handle_tokens(text: &str) -> String {
    text.split_whitespace()
        .map(|tok| {
            let lower = tok.to_ascii_lowercase();
            if let Some((_, repl)) = LEET_WORDS.iter().find(|(k, _)| *k == lower) {
                return (*repl).to_string();
            }
            let has_alpha = tok.bytes().any(|b| b.is_ascii_alphabetic());
            let has_digit = tok.bytes().any(|b| b.is_ascii_digit());
            if tok.len() >= 3
                && tok.is_ascii()
                && tok.bytes().all(|b| b.is_ascii_alphanumeric())
                && has_alpha
                && has_digit
                && !matches!(lower.as_str(), "mp3" | "2step")
                && !lower.ends_with("st")
                && !lower.ends_with("nd")
                && !lower.ends_with("rd")
                && !lower.ends_with("th")
            {
                let mut converted = String::with_capacity(tok.len());
                for ch in tok.chars() {
                    let mapped = match ch {
                        '0' => 'o',
                        '1' => 'i',
                        '3' => 'e',
                        '4' => 'a',
                        '5' => 's',
                        '7' => 't',
                        other => other.to_ascii_lowercase(),
                    };
                    converted.push(mapped);
                }
                return title_case_word(&converted);
            }
            tok.to_string()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn normalize_speech_casing(text: &str) -> String {
    text.split_whitespace()
        .map(|tok| {
            let alpha_only: String = tok.chars().filter(|c| c.is_ascii_alphabetic()).collect();
            if alpha_only.len() >= 3
                && alpha_only.chars().all(|c| c.is_ascii_uppercase())
                && !KEEP_ACRONYMS.contains(&alpha_only.as_str())
            {
                let mut first_done = false;
                tok.chars()
                    .map(|c| {
                        if c.is_ascii_alphabetic() {
                            if !first_done {
                                first_done = true;
                                c.to_ascii_uppercase()
                            } else {
                                c.to_ascii_lowercase()
                            }
                        } else {
                            c
                        }
                    })
                    .collect()
            } else {
                tok.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_artist_pronounceable(cleaned: &str) -> bool {
    let mut pronounceable = 0usize;
    for raw_word in cleaned.split_whitespace() {
        let lower = raw_word.to_lowercase();
        if matches!(
            lower.as_str(),
            "and" | "with" | "featuring" | "the" | "of" | "in" | "on" | "by"
        ) {
            continue;
        }
        let has_non_ascii_letter = raw_word.chars().any(|c| c.is_alphabetic() && !c.is_ascii());
        if has_non_ascii_letter {
            if has_consecutive_digits(raw_word, 3) {
                return false;
            }
            pronounceable += 1;
            continue;
        }
        let upper: String = raw_word
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_uppercase())
            .collect();
        if upper.is_empty() {
            continue;
        }
        if KEEP_ACRONYMS.contains(&upper.as_str())
            || (upper.len() == 2 && upper.bytes().all(|b| b.is_ascii_uppercase()))
            || (upper.len() <= 4 && upper.bytes().all(|b| b.is_ascii_digit()))
        {
            pronounceable += 1;
            continue;
        }
        let alpha: String = raw_word
            .chars()
            .filter(|c| c.is_ascii_alphabetic())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        if alpha.is_empty() || has_consecutive_digits(raw_word, 2) {
            return false;
        }
        let Some(first_vowel) = alpha.find(|c| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y'))
        else {
            return false;
        };
        let onset = &alpha[..first_vowel];
        if onset.len() >= 2 && !VALID_ONSET_CLUSTERS.contains(&onset) {
            return false;
        }
        if has_consonant_run(&alpha, 5) {
            return false;
        }
        pronounceable += 1;
    }
    pronounceable > 0
}

fn has_consecutive_digits(s: &str, min_run: usize) -> bool {
    let mut run = 0usize;
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            run += 1;
            if run >= min_run {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

fn has_consonant_run(alpha_lower: &str, min_run: usize) -> bool {
    let mut run = 0usize;
    for ch in alpha_lower.chars() {
        if ch.is_ascii_alphabetic() && !matches!(ch, 'a' | 'e' | 'i' | 'o' | 'u' | 'y') {
            run += 1;
            if run >= min_run {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

fn is_url_delimiter(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '|' | '(' | ')' | '[' | ']' | '{' | '}' | '【' | '】' | '（' | '）' | '［' | '］' | '"' | '\''
        )
}

fn is_bare_url_token(tok: &str) -> bool {
    let lower = tok.to_ascii_lowercase();
    let trimmed = lower.trim_end_matches([',', ';', ':', '!', '?']);
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return true;
    }
    if let Some(rest) = trimmed.strip_prefix("www.") {
        return rest.contains('.');
    }
    if trimmed.is_empty() || trimmed.ends_with('.') || trimmed.starts_with('.') {
        return false;
    }
    let host = trimmed.split('/').next().unwrap_or("");
    if !host.contains('.') || host.contains("..") {
        return false;
    }
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return false;
    }
    let tld = host.rsplit('.').next().unwrap_or("");
    matches!(
        tld,
        "com" | "net"
            | "org"
            | "io"
            | "co"
            | "me"
            | "ly"
            | "be"
            | "link"
            | "gg"
            | "fm"
            | "tv"
            | "app"
            | "dev"
            | "site"
            | "shop"
            | "store"
            | "xyz"
            | "info"
            | "uk"
            | "de"
            | "fr"
            | "ru"
            | "jp"
            | "cc"
            | "to"
            | "gl"
            | "sh"
            | "ai"
    )
}

fn strip_urls(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut token_start: Option<usize> = None;
    for (idx, ch) in s.char_indices() {
        if is_url_delimiter(ch) {
            if let Some(start) = token_start.take() {
                let tok = &s[start..idx];
                if !is_bare_url_token(tok) {
                    out.push_str(tok);
                }
            }
            out.push(ch);
        } else if token_start.is_none() {
            token_start = Some(idx);
        }
    }
    if let Some(start) = token_start {
        let tok = &s[start..];
        if !is_bare_url_token(tok) {
            out.push_str(tok);
        }
    }
    collapse_ws(&out)
}

fn is_emoji_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{1F000}'..='\u{1FAFF}'
            | '\u{2600}'..='\u{27BF}'
            | '\u{2300}'..='\u{23FF}'
            | '\u{2B00}'..='\u{2BFF}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{200D}'
            | '\u{20E3}'
            | '\u{E0020}'..='\u{E007F}'
    )
}

fn strip_emojis(s: &str) -> String {
    s.chars().filter(|&c| !is_emoji_char(c)).collect()
}

fn sanitize_subtitle(raw: &str) -> String {
    let without_urls = strip_urls(raw);
    let cleaned = strip_brackets_if(&without_urls, |inner| inner.trim().is_empty());
    let collapsed = collapse_ws(&cleaned);
    if collapsed.chars().count() <= 140 {
        return collapsed;
    }
    let truncated = truncate_on_word(&collapsed, 139);
    format!("{truncated}…")
}

fn contains_phrase_word_bounded(haystack: &str, phrase: &str) -> bool {
    let hay_low = haystack.to_ascii_lowercase();
    let needle_low = phrase.to_ascii_lowercase();
    let mut offset = 0usize;
    while let Some(rel) = hay_low[offset..].find(&needle_low) {
        let start = offset + rel;
        let end = start + needle_low.len();
        let prev_ok = hay_low[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        let next_ok = hay_low[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric());
        if prev_ok && next_ok {
            return true;
        }
        let step = hay_low[start..].chars().next().map_or(1, char::len_utf8);
        offset = start + step;
    }
    false
}

fn strip_unbracketed_free_dl(s: &str) -> String {
    let mut out = replace_phrase_ci(s, "free download", "");
    out = replace_phrase_ci(&out, "free dl", "");
    out
}

fn strip_at_handles(s: &str) -> String {
    s.split_whitespace()
        .filter(|tok| !tok.starts_with('@'))
        .collect::<Vec<_>>()
        .join(" ")
}

fn strip_hashtags(s: &str) -> String {
    s.split_whitespace()
        .filter(|tok| !(tok.starts_with('#') && tok.len() > 1))
        .collect::<Vec<_>>()
        .join(" ")
}

fn strip_audio_extensions(s: &str) -> String {
    let mut out = s.to_string();
    for ext in [".mp3", ".wav", ".flac", ".m4a", ".ogg", ".aiff"] {
        let lower = out.to_ascii_lowercase();
        if let Some(pos) = lower.rfind(ext)
            && pos + ext.len() == out.len()
        {
            out.truncate(pos);
        }
    }
    out
}

fn strip_leading_track_num(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_digit() && i < 2 {
        i += 1;
    }
    if i == 0 || i >= bytes.len() {
        return s.to_string();
    }
    let mut j = i;
    while j < bytes.len() && bytes[j] == b' ' {
        j += 1;
    }
    if j < bytes.len() && matches!(bytes[j], b'.' | b')' | b'-') {
        let rest = s[j + 1..].trim_start();
        if rest.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
            return rest.to_string();
        }
    }
    s.to_string()
}

fn strip_bpm_and_key_brackets(s: &str) -> String {
    strip_brackets_if(s, |inner| {
        let low = inner.trim().to_ascii_lowercase();
        if low.ends_with("bpm") || low.ends_with("kbps") {
            return true;
        }
        crate::dj::parse_camelot_key(inner).is_some()
            && inner.trim().len() <= 8
    })
}

fn strip_noise_brackets(s: &str, keywords: &[&str]) -> String {
    strip_brackets_if(s, |inner| {
        let trimmed = inner.trim();
        trimmed.is_empty() || keywords.iter().any(|kw| contains_phrase_word_bounded(trimmed, kw))
    })
}

fn matching_close_bracket(open: char) -> Option<char> {
    match open {
        '[' => Some(']'),
        '(' => Some(')'),
        '{' => Some('}'),
        '【' => Some('】'),
        '（' => Some('）'),
        '［' => Some('］'),
        _ => None,
    }
}

fn strip_brackets_if(s: &str, should_strip: impl Fn(&str) -> bool) -> String {
    let chars: Vec<char> = s.chars().collect();
    strip_brackets_recursive(&chars, &should_strip, 0)
}

fn strip_brackets_recursive(
    chars: &[char],
    should_strip: &impl Fn(&str) -> bool,
    depth: usize,
) -> String {
    if depth >= 16 {
        return chars.iter().collect();
    }
    let mut out = String::with_capacity(chars.len());
    let mut i = 0usize;
    while i < chars.len() {
        let open = chars[i];
        if let Some(close) = matching_close_bracket(open) {
            let mut nesting = 1usize;
            let mut j = i + 1;
            let mut matched = None;
            while j < chars.len() {
                if chars[j] == open {
                    nesting += 1;
                } else if chars[j] == close {
                    nesting -= 1;
                    if nesting == 0 {
                        matched = Some(j);
                        break;
                    }
                }
                j += 1;
            }
            if let Some(close_pos) = matched {
                let inner_clean =
                    strip_brackets_recursive(&chars[i + 1..close_pos], should_strip, depth + 1);
                if !should_strip(&inner_clean) {
                    out.push(open);
                    out.push_str(inner_clean.trim());
                    out.push(close);
                }
                i = close_pos + 1;
                continue;
            } else {
                // Unclosed bracket: strip through end if contents match noise criteria.
                let inner_clean =
                    strip_brackets_recursive(&chars[i + 1..], should_strip, depth + 1);
                if !should_strip(&inner_clean) {
                    out.push(open);
                    out.push_str(&inner_clean);
                }
                break;
            }
        }
        out.push(open);
        i += 1;
    }
    out
}

fn strip_prod_by_tail(s: &str) -> String {
    let low = s.to_ascii_lowercase();
    for marker in [" prod. by ", " prod by ", " produced by "] {
        if let Some(idx) = low.find(marker) {
            return s[..idx].trim().to_string();
        }
    }
    s.to_string()
}

fn strip_leading_artist_prefix(title: &str, artist: &str) -> String {
    let tl = title.to_ascii_lowercase();
    let al = artist.to_ascii_lowercase();
    if let Some(rest) = tl.strip_prefix(&al) {
        let rest_trimmed = rest.trim_start();
        for sep in ["-", "–", "—", ":", "|"] {
            if rest_trimmed.starts_with(sep) {
                let offset = title.len() - rest_trimmed.len() + sep.len();
                return title[offset..].trim().to_string();
            }
        }
    }
    title.to_string()
}

fn replace_phrase_ci(s: &str, needle: &str, repl: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let s_low = s.to_ascii_lowercase();
    let needle_low = needle.to_ascii_lowercase();
    let mut cursor = 0usize;
    while cursor < s.len() {
        if let Some(rel) = s_low[cursor..].find(&needle_low) {
            let start = cursor + rel;
            let end = start + needle_low.len();
            let prev_ok = s[..start]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric());
            let next_ok = s[end..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphanumeric());
            // For "w/" allow an attached word right after '/' (e.g. "w/Bass").
            let next_boundary = if needle_low.ends_with('/') {
                true
            } else {
                next_ok
            };
            if prev_ok && next_boundary {
                out.push_str(&s[cursor..start]);
                out.push_str(repl);
                cursor = end;
            } else {
                let step = s[start..].chars().next().map_or(1, char::len_utf8);
                out.push_str(&s[cursor..start + step]);
                cursor = start + step;
            }
        } else {
            out.push_str(&s[cursor..]);
            break;
        }
    }
    out
}

fn replace_word_ci(s: &str, word: &str, repl: &str) -> String {
    s.split_whitespace()
        .map(|tok| {
            if tok.eq_ignore_ascii_case(word) {
                repl
            } else {
                tok
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn title_case_word(w: &str) -> String {
    let mut chars = w.chars();
    match chars.next() {
        Some(first) => first.to_ascii_uppercase().to_string() + &chars.as_str().to_ascii_lowercase(),
        None => String::new(),
    }
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_on_word(s: &str, max_chars: usize) -> String {
    let collected: String = s.chars().take(max_chars).collect();
    if let Some(idx) = collected.rfind(' ')
        && idx > max_chars / 2
    {
        return collected[..idx].trim().to_string();
    }
    collected.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_model::TrackUser;

    fn sample_track(title: &str, artist: &str) -> Track {
        Track {
            id: 42,
            title: title.to_string(),
            user: Some(TrackUser {
                username: artist.to_string(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn cleans_artist_names_and_rejects_unpronounceable_handles() {
        assert_eq!(
            clean_artist_for_dj_speech("LXST CXNTURY"),
            Some("Lost Century".to_string())
        );
        assert_eq!(
            clean_artist_for_dj_speech("Sub Focus (Official)"),
            Some("Sub Focus".to_string())
        );
        assert_eq!(clean_artist_for_dj_speech("deadmau5"), Some("Deadmouse".to_string()));
        assert_eq!(clean_artist_for_dj_speech("sxythx"), None);
        assert_eq!(clean_artist_for_dj_speech("x9999"), None);
        assert_eq!(clean_artist_for_dj_speech("—"), None);
    }

    #[test]
    fn cleans_titles_of_noise_brackets_and_artist_prefix() {
        assert_eq!(
            clean_title_for_dj_speech("Sub Focus - Desire (Official Audio) [FREE DL] (174 BPM)", "Sub Focus"),
            "Desire"
        );
        assert_eq!(
            clean_title_for_dj_speech("01 - Midnight Drive.mp3 [8A]", "Artist"),
            "Midnight Drive"
        );
    }

    #[test]
    fn normalizes_years_and_symbols_for_speech() {
        assert_eq!(
            normalize_for_speech("Back to 2019 & 2005 — Dr. Bass 100%"),
            "Back to twenty nineteen and two thousand five, Doctor Bass 100 percent"
        );
        assert_eq!(normalize_for_speech("Class of 2000"), "Class of two thousand");
    }

    #[test]
    fn script_generator_avoids_immediate_repeats_and_mentions_host_on_cold_open() {
        let mut script_gen = DjScriptGenerator::new();
        let tr = sample_track("Solar System [FREE DL]", "Sub Focus");
        let open = script_gen.build_line(
            DjAnnounceReason::ColdOpen,
            DjArchetype::DeepFlow,
            DjVoiceId::Maya,
            Some(&tr),
            10,
        );
        assert!(open.speech_text.contains("Maya"));
        assert!(open.speech_text.contains("Good morning"));
        assert!(open.speech_text.contains("Sub Focus"));
        assert!(open.speech_text.contains("Solar System"));

        let mut seen = std::collections::HashSet::new();
        for _ in 0..3 {
            let line = script_gen.build_line(
                DjAnnounceReason::SetTransition,
                DjArchetype::PeakEnergy,
                DjVoiceId::Xavier,
                Some(&tr),
                21,
            );
            seen.insert(line.speech_text);
        }
        assert_eq!(seen.len(), 3);
    }

    #[test]
    fn sanitizer_strips_urls_nested_brackets_emojis_and_preserves_real_words() {
        // URL stripping before pipe/underscore replacement, including wrapped & bare URLs.
        assert_eq!(
            clean_title_for_dj_speech(
                "Midnight (https://soundcloud.com/x/y) www.example.com bit.ly/abc https://a.co|Remix",
                "Artist"
            ),
            "Midnight Remix"
        );
        // Nested, unclosed, full-width CJK brackets, and unbracketed FREE DL.
        assert_eq!(
            clean_title_for_dj_speech("Pulse (Original Mix [FREE DL])", "Artist"),
            "Pulse (Original Mix)"
        );
        assert_eq!(
            clean_title_for_dj_speech("Pulse (Official (Audio) [FREE DL])", "Artist"),
            "Pulse"
        );
        assert_eq!(clean_title_for_dj_speech("Pulse 【FREE DL】", "Artist"), "Pulse");
        assert_eq!(clean_title_for_dj_speech("Pulse [FREE DL", "Artist"), "Pulse");
        assert_eq!(clean_title_for_dj_speech("Pulse - FREE DL", "Artist"), "Pulse");

        // Word-boundary safety: real words must not be corrupted.
        assert_eq!(
            normalize_for_speech("Dreams. Drums. Soft. Defeat."),
            "Dreams. Drums. Soft. Defeat."
        );
        assert_eq!(
            clean_title_for_dj_speech("Sky (Freedom Mix) (Endless Edit) (Birthday Mix)", "Artist"),
            "Sky (Freedom Mix) (Endless Edit) (Birthday Mix)"
        );

        // Unknown artist filtered from speech.
        assert_eq!(clean_artist_for_dj_speech("Unknown"), None);
        let mut g = DjScriptGenerator::new();
        let unknown_track = sample_track("Night Sky", "Unknown");
        let line = g.build_line(
            DjAnnounceReason::ColdOpen,
            DjArchetype::DeepFlow,
            DjVoiceId::Xavier,
            Some(&unknown_track),
            14,
        );
        assert!(!line.speech_text.to_lowercase().contains("unknown"));

        // Non-ASCII script names and numeric artists accepted.
        assert_eq!(clean_artist_for_dj_speech("Lärm"), Some("Lärm".to_string()));
        assert_eq!(clean_artist_for_dj_speech("Björk"), Some("Björk".to_string()));
        assert_eq!(clean_artist_for_dj_speech("Süd"), Some("Süd".to_string()));
        assert_eq!(clean_artist_for_dj_speech("東京事変"), Some("東京事変".to_string()));
        assert_eq!(clean_artist_for_dj_speech("Кино"), Some("Кино".to_string()));
        assert_eq!(clean_artist_for_dj_speech("فيروز"), Some("فيروز".to_string()));
        assert_eq!(
            clean_artist_for_dj_speech("21 Savage"),
            Some("21 Savage".to_string())
        );
        assert_eq!(clean_artist_for_dj_speech("U2"), Some("U2".to_string()));

        // Emojis stripped from speech, subtitles sanitized and capped at 140 chars.
        assert_eq!(normalize_for_speech("Fire 🔥 track 🎧✨"), "Fire track");
        let long_url_title = format!(
            "Super Long Track Title {} (https://example.com/path)",
            "word ".repeat(40)
        );
        let long_tr = sample_track(&long_url_title, "Artist");
        let long_line = g.build_line(
            DjAnnounceReason::ColdOpen,
            DjArchetype::DeepFlow,
            DjVoiceId::Maya,
            Some(&long_tr),
            12,
        );
        assert!(long_line.subtitle.chars().count() <= 140);
        assert!(!long_line.subtitle.contains("https://"));
    }
}
