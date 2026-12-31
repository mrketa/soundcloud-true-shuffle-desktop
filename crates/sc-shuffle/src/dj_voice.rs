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

const RECENT_KEYS_LIMIT: usize = 40;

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
    pub back_announce: Option<String>,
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

    fn choose_template_index(&self, templates: &[ScriptTemplate], rng: &mut impl Rng) -> usize {
        if templates.len() <= 1 {
            return 0;
        }
        let fresh: Vec<usize> = templates
            .iter()
            .enumerate()
            .filter(|(_, t)| !self.recent_keys.contains(&t.key))
            .map(|(i, _)| i)
            .collect();
        if !fresh.is_empty() {
            return fresh[rng.random_range(0..fresh.len())];
        }
        // True LRU fallback: rank templates by their oldest recency position in `recent_keys`
        // and only pick from the oldest half so the most recent lines can never repeat back-to-back.
        let mut ranked: Vec<(usize, usize)> = templates
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let last_pos = self
                    .recent_keys
                    .iter()
                    .rposition(|k| *k == t.key)
                    .unwrap_or(0);
                (i, last_pos)
            })
            .collect();
        ranked.sort_by_key(|&(_, last_pos)| last_pos);
        let window = (templates.len() / 2).max(1);
        ranked[rng.random_range(0..window)].0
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

        let lane = match archetype {
            DjArchetype::Warmup => "something mellow",
            DjArchetype::PeakEnergy => "some faster tracks",
            DjArchetype::DeepFlow => "a steady groove",
            DjArchetype::Discovery => "some stuff you haven't heard",
        };

        let templates: Vec<ScriptTemplate> = if voice == DjVoiceId::Ben {
            let (ben_greeting, ben_greeting_lc) = match daypart {
                DjDaypart::Morning => ("Good morning", "good morning"),
                DjDaypart::Afternoon => ("Good afternoon", "good afternoon"),
                DjDaypart::Evening => ("Good evening", "good evening"),
                DjDaypart::Night => ("Hey, what's going on", "what's going on"),
            };
            match reason {
                DjAnnounceReason::VoicePreview => vec![
                    ScriptTemplate {
                        key: "ben-preview-1",
                        speech: "Hey, what's going on. Ben here. Ready whenever you want to play something.".to_string(),
                        subtitle: "Hey, what's going on. Ben here. Ready whenever you want to play something.".to_string(),
                    },
                    ScriptTemplate {
                        key: "ben-preview-2",
                        speech: "Ben here. Soundcheck's good on my end. Let's get into it.".to_string(),
                        subtitle: "Ben here. Soundcheck's good on my end. Let's get into it.".to_string(),
                    },
                    ScriptTemplate {
                        key: "ben-preview-3",
                        speech: "Hey, it's Ben. I'll handle the transitions and keep things moving.".to_string(),
                        subtitle: "Hey, it's Ben. I'll handle the transitions and keep things moving.".to_string(),
                    },
                    ScriptTemplate {
                        key: "ben-preview-4",
                        speech: "Ben on deck. Everything sounds clean, ready when you are.".to_string(),
                        subtitle: "Ben on deck. Everything sounds clean, ready when you are.".to_string(),
                    },
                    ScriptTemplate {
                        key: "ben-preview-5",
                        speech: "One, two. Ben here. Ready to put together a mix for you.".to_string(),
                        subtitle: "One, two. Ben here. Ready to put together a mix for you.".to_string(),
                    },
                ],
                DjAnnounceReason::ColdOpen => {
                    if track.is_some() {
                        vec![
                            ScriptTemplate {
                                key: "ben-open-1",
                                speech: format!("{ben_greeting}. Ben here. Starting off with {pair_comma}."),
                                subtitle: format!("{ben_greeting}. Ben here. Starting off with {pair_comma}."),
                            },
                            ScriptTemplate {
                                key: "ben-open-2",
                                speech: format!("Hey, {ben_greeting_lc}. It's Ben. First up, {pair_with}."),
                                subtitle: format!("Hey, {ben_greeting_lc}. It's Ben. First up, {pair_with}."),
                            },
                            ScriptTemplate {
                                key: "ben-open-3",
                                speech: format!("Hey, it's Ben. Getting things started with {pair_on}."),
                                subtitle: format!("Hey, it's Ben. Getting things started with {pair_on}."),
                            },
                            ScriptTemplate {
                                key: "ben-open-4",
                                speech: format!("{ben_greeting}, Ben here. Got {lane} lined up, starting with {pair_comma}."),
                                subtitle: format!("{ben_greeting}, Ben here. Got {lane} lined up, starting with {pair_comma}."),
                            },
                            ScriptTemplate {
                                key: "ben-open-5",
                                speech: format!("Good to have you back, Ben here. Opening with {pair_with}."),
                                subtitle: format!("Good to have you back, Ben here. Opening with {pair_with}."),
                            },
                            ScriptTemplate {
                                key: "ben-open-6",
                                speech: format!("{ben_greeting}. Ben here. Put a few together for you, {pair_comma} first."),
                                subtitle: format!("{ben_greeting}. Ben here. Put a few together for you, {pair_comma} first."),
                            },
                        ]
                    } else {
                        vec![ScriptTemplate {
                            key: "ben-open-empty",
                            speech: format!("{ben_greeting}, Ben here. Hit play whenever you're ready."),
                            subtitle: format!("{ben_greeting}, Ben here. Hit play whenever you're ready."),
                        }]
                    }
                }
                DjAnnounceReason::SkipRecalibrate => vec![
                    ScriptTemplate {
                        key: "ben-recal-1",
                        speech: format!("Got you. Switching it up with {pair_comma}."),
                        subtitle: format!("Got you. Switching it up with {pair_comma}."),
                    },
                    ScriptTemplate {
                        key: "ben-recal-2",
                        speech: format!("Alright, let's try a different angle. Here's {pair_with}."),
                        subtitle: format!("Alright, let's try a different angle. Here's {pair_with}."),
                    },
                    ScriptTemplate {
                        key: "ben-recal-3",
                        speech: format!("Fair enough. Moving on, {lead_target} up first."),
                        subtitle: format!("Fair enough. Moving on, {lead_target} up first."),
                    },
                    ScriptTemplate {
                        key: "ben-recal-4",
                        speech: format!("Moving past that one. Let's try {pair_comma}."),
                        subtitle: format!("Moving past that one. Let's try {pair_comma}."),
                    },
                    ScriptTemplate {
                        key: "ben-recal-5",
                        speech: format!("Not feeling that one right now. Here's {pair_on} instead."),
                        subtitle: format!("Not feeling that one right now. Here's {pair_on} instead."),
                    },
                    ScriptTemplate {
                        key: "ben-recal-6",
                        speech: format!("Say less. Going with {pair_with} next."),
                        subtitle: format!("Say less. Going with {pair_with} next."),
                    },
                ],
                DjAnnounceReason::VibeSwitch => vec![
                    ScriptTemplate {
                        key: "ben-switch-1",
                        speech: format!("Switching it up. Moving into {lane}, starting with {pair_on}."),
                        subtitle: format!("Switching it up. Moving into {lane}, starting with {pair_on}."),
                    },
                    ScriptTemplate {
                        key: "ben-switch-2",
                        speech: format!("Let's take it somewhere else. {lane}, {lead_target} first."),
                        subtitle: format!("Let's take it somewhere else. {lane}, {lead_target} first."),
                    },
                    ScriptTemplate {
                        key: "ben-switch-3",
                        speech: format!("Different vibe next. Here's {pair_with}."),
                        subtitle: format!("Different vibe next. Here's {pair_with}."),
                    },
                    ScriptTemplate {
                        key: "ben-switch-4",
                        speech: format!("Changing lanes for a few. {lane}, starting with {pair_comma}."),
                        subtitle: format!("Changing lanes for a few. {lane}, starting with {pair_comma}."),
                    },
                    ScriptTemplate {
                        key: "ben-switch-5",
                        speech: format!("Got {lane} lined up now. {pair_with} kicking things off."),
                        subtitle: format!("Got {lane} lined up now. {pair_with} kicking things off."),
                    },
                    ScriptTemplate {
                        key: "ben-switch-6",
                        speech: format!("Switching over to {lane}. This is {pair_on}."),
                        subtitle: format!("Switching over to {lane}. This is {pair_on}."),
                    },
                ],
                DjAnnounceReason::DiscoveryExpand => vec![
                    ScriptTemplate {
                        key: "ben-disc-1",
                        speech: format!("Pulled a few new ones into your queue. Up next, {pair_comma}."),
                        subtitle: format!("Pulled a few new ones into your queue. Up next, {pair_comma}."),
                    },
                    ScriptTemplate {
                        key: "ben-disc-2",
                        speech: format!("Added a couple tracks I don't think you've heard. Listen out for {pair_on}."),
                        subtitle: format!("Added a couple tracks I don't think you've heard. Listen out for {pair_on}."),
                    },
                    ScriptTemplate {
                        key: "ben-disc-3",
                        speech: format!("Now some stuff I don't think you've heard. {lead_target} up first."),
                        subtitle: format!("Now some stuff I don't think you've heard. {lead_target} up first."),
                    },
                    ScriptTemplate {
                        key: "ben-disc-4",
                        speech: format!("Mixed a few fresh finds into the queue. First one is {pair_with}."),
                        subtitle: format!("Mixed a few fresh finds into the queue. First one is {pair_with}."),
                    },
                    ScriptTemplate {
                        key: "ben-disc-5",
                        speech: format!("Got a few new names matching your taste. Starting with {pair_comma}."),
                        subtitle: format!("Got a few new names matching your taste. Starting with {pair_comma}."),
                    },
                    ScriptTemplate {
                        key: "ben-disc-6",
                        speech: format!("Brought in some outside picks. Check out {pair_on} next."),
                        subtitle: format!("Brought in some outside picks. Check out {pair_on} next."),
                    },
                ],
                DjAnnounceReason::SetTransition => {
                    let mut list = match archetype {
                        DjArchetype::Warmup => vec![
                            ScriptTemplate {
                                key: "ben-trans-warm-1",
                                speech: format!("Easing it back a bit. Next up, {pair_comma}."),
                                subtitle: format!("Easing it back a bit. Next up, {pair_comma}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-warm-2",
                                speech: format!("Keeping it mellow with {pair_with}."),
                                subtitle: format!("Keeping it mellow with {pair_with}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-warm-3",
                                speech: format!("More of those laid-back vibes. Here's {pair_on}."),
                                subtitle: format!("More of those laid-back vibes. Here's {pair_on}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-warm-4",
                                speech: format!("Keeping things easy right here. {pair_comma}."),
                                subtitle: format!("Keeping things easy right here. {pair_comma}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-warm-5",
                                speech: format!("Slowing the pace a touch with {pair_with}."),
                                subtitle: format!("Slowing the pace a touch with {pair_with}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-warm-6",
                                speech: format!("Taking it easy. Coming up, {lead_target}."),
                                subtitle: format!("Taking it easy. Coming up, {lead_target}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-warm-7",
                                speech: format!("Soft handoff into {pair_on}."),
                                subtitle: format!("Soft handoff into {pair_on}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-warm-8",
                                speech: format!("Something calmer next. This is {pair_comma}."),
                                subtitle: format!("Something calmer next. This is {pair_comma}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-warm-9",
                                speech: format!("No rush on this stretch. Next is {pair_with}."),
                                subtitle: format!("No rush on this stretch. Next is {pair_with}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-warm-10",
                                speech: format!("Another easygoing one here, {pair_on}."),
                                subtitle: format!("Another easygoing one here, {pair_on}."),
                            },
                        ],
                        DjArchetype::PeakEnergy => vec![
                            ScriptTemplate {
                                key: "ben-trans-peak-1",
                                speech: format!("Picking the pace up. Here's {pair_with}."),
                                subtitle: format!("Picking the pace up. Here's {pair_with}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-peak-2",
                                speech: format!("Keeping it moving with {lead_target}."),
                                subtitle: format!("Keeping it moving with {lead_target}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-peak-3",
                                speech: format!("Turning it up a bit. {pair_on} next."),
                                subtitle: format!("Turning it up a bit. {pair_on} next."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-peak-4",
                                speech: format!("Got a faster one next. {pair_comma}."),
                                subtitle: format!("Got a faster one next. {pair_comma}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-peak-5",
                                speech: format!("Keeping the energy up with {pair_with}."),
                                subtitle: format!("Keeping the energy up with {pair_with}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-peak-6",
                                speech: format!("Straight into another quick one, {pair_on}."),
                                subtitle: format!("Straight into another quick one, {pair_on}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-peak-7",
                                speech: format!("Let's keep that pace going. {lead_target} up next."),
                                subtitle: format!("Let's keep that pace going. {lead_target} up next."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-peak-8",
                                speech: format!("More of that energy. Next up, {pair_comma}."),
                                subtitle: format!("More of that energy. Next up, {pair_comma}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-peak-9",
                                speech: format!("Pushing it forward with {pair_with}."),
                                subtitle: format!("Pushing it forward with {pair_with}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-peak-10",
                                speech: format!("Keeping things loud right here, {pair_on}."),
                                subtitle: format!("Keeping things loud right here, {pair_on}."),
                            },
                        ],
                        DjArchetype::DeepFlow => vec![
                            ScriptTemplate {
                                key: "ben-trans-deep-1",
                                speech: format!("More of those type of vibes. Next up, {pair_comma}."),
                                subtitle: format!("More of those type of vibes. Next up, {pair_comma}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-deep-2",
                                speech: format!("Staying in this pocket. Up next, {pair_with}."),
                                subtitle: format!("Staying in this pocket. Up next, {pair_with}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-deep-3",
                                speech: format!("Keeping it steady with {lead_target}."),
                                subtitle: format!("Keeping it steady with {lead_target}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-deep-4",
                                speech: format!("Right along the same lines. Here's {pair_on}."),
                                subtitle: format!("Right along the same lines. Here's {pair_on}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-deep-5",
                                speech: format!("Continuing this run with {pair_with}."),
                                subtitle: format!("Continuing this run with {pair_with}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-deep-6",
                                speech: format!("Keeping the same vibe going. This is {pair_comma}."),
                                subtitle: format!("Keeping the same vibe going. This is {pair_comma}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-deep-7",
                                speech: format!("Rolling straight into {pair_on}."),
                                subtitle: format!("Rolling straight into {pair_on}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-deep-8",
                                speech: format!("Staying locked in here. {lead_target} next."),
                                subtitle: format!("Staying locked in here. {lead_target} next."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-deep-9",
                                speech: format!("Another one that sits right here, {pair_with}."),
                                subtitle: format!("Another one that sits right here, {pair_with}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-deep-10",
                                speech: format!("A few more like that. {pair_comma} up next."),
                                subtitle: format!("A few more like that. {pair_comma} up next."),
                            },
                        ],
                        DjArchetype::Discovery => vec![
                            ScriptTemplate {
                                key: "ben-trans-disc-1",
                                speech: format!("Now some stuff I don't think you've heard. Take a listen to {pair_on}."),
                                subtitle: format!("Now some stuff I don't think you've heard. Take a listen to {pair_on}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-disc-2",
                                speech: format!("Switching it up with something fresh, {pair_comma}."),
                                subtitle: format!("Switching it up with something fresh, {pair_comma}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-disc-3",
                                speech: format!("Something newer next. Here's {pair_with}."),
                                subtitle: format!("Something newer next. Here's {pair_with}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-disc-4",
                                speech: format!("Trying a slightly different pick, {pair_comma}."),
                                subtitle: format!("Trying a slightly different pick, {pair_comma}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-disc-5",
                                speech: format!("Something outside your usual rotation, {pair_on}."),
                                subtitle: format!("Something outside your usual rotation, {pair_on}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-disc-6",
                                speech: format!("Throwing a new one in. {lead_target} next."),
                                subtitle: format!("Throwing a new one in. {lead_target} next."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-disc-7",
                                speech: format!("Fresh pick coming up, {pair_with}."),
                                subtitle: format!("Fresh pick coming up, {pair_with}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-disc-8",
                                speech: format!("Mixing it up a bit with {pair_comma}."),
                                subtitle: format!("Mixing it up a bit with {pair_comma}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-disc-9",
                                speech: format!("See what you think of this one, {pair_on}."),
                                subtitle: format!("See what you think of this one, {pair_on}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-disc-10",
                                speech: format!("New pick up next, {pair_with}."),
                                subtitle: format!("New pick up next, {pair_with}."),
                            },
                        ],
                    };
                    list.extend([
                        ScriptTemplate {
                            key: "ben-trans-any-1",
                            speech: format!("Next up, {pair_comma}."),
                            subtitle: format!("Next up, {pair_comma}."),
                        },
                        ScriptTemplate {
                            key: "ben-trans-any-2",
                            speech: format!("Got {pair_with} coming up."),
                            subtitle: format!("Got {pair_with} coming up."),
                        },
                        ScriptTemplate {
                            key: "ben-trans-any-3",
                            speech: format!("Moving right along to {pair_on}."),
                            subtitle: format!("Moving right along to {pair_on}."),
                        },
                        ScriptTemplate {
                            key: "ben-trans-any-4",
                            speech: format!("This is {pair_comma}."),
                            subtitle: format!("This is {pair_comma}."),
                        },
                        ScriptTemplate {
                            key: "ben-trans-any-5",
                            speech: format!("Up next is {pair_with}. Take a listen."),
                            subtitle: format!("Up next is {pair_with}. Take a listen."),
                        },
                    ]);
                    if let Some(t) = track {
                        if let Some(genre) = clean_genre_for_dj_speech(t) {
                            list.push(ScriptTemplate {
                                key: "ben-ctx-genre-1",
                                speech: format!("Next, more {genre}. {pair_comma}."),
                                subtitle: format!("Next, more {genre}. {pair_comma}."),
                            });
                            list.push(ScriptTemplate {
                                key: "ben-ctx-genre-2",
                                speech: format!("Keeping it in {genre}. Here's {pair_with}."),
                                subtitle: format!("Keeping it in {genre}. Here's {pair_with}."),
                            });
                        }
                        if let Some(year) = extract_release_year_for_dj(t) {
                            list.push(ScriptTemplate {
                                key: "ben-ctx-year-1",
                                speech: format!("One from {year} next, {pair_comma}."),
                                subtitle: format!("One from {year} next, {pair_comma}."),
                            });
                        }
                        if is_underground_gem(t) {
                            list.push(ScriptTemplate {
                                key: "ben-ctx-gem-1",
                                speech: format!("Smaller cut I found, {pair_with}."),
                                subtitle: format!("Smaller cut I found, {pair_with}."),
                            });
                        }
                        if is_long_journey(t) {
                            list.push(ScriptTemplate {
                                key: "ben-ctx-long-1",
                                speech: format!("Longer track coming up, {pair_comma}."),
                                subtitle: format!("Longer track coming up, {pair_comma}."),
                            });
                        }
                    }
                    if daypart == DjDaypart::Night {
                        list.push(ScriptTemplate {
                            key: "ben-ctx-night-1",
                            speech: format!("Good one for late night. {pair_comma}."),
                            subtitle: format!("Good one for late night. {pair_comma}."),
                        });
                    } else if daypart == DjDaypart::Morning {
                        list.push(ScriptTemplate {
                            key: "ben-ctx-morning-1",
                            speech: format!("Easy morning pick, {pair_with}."),
                            subtitle: format!("Easy morning pick, {pair_with}."),
                        });
                    }
                    list
                }
            }
        } else {
            match reason {
            DjAnnounceReason::VoicePreview => vec![
                ScriptTemplate {
                    key: "preview-1",
                    speech: format!("{lead} Ready whenever you are."),
                    subtitle: format!("{lead} Ready whenever you are."),
                },
                ScriptTemplate {
                    key: "preview-2",
                    speech: format!("{lead} I'll handle the transitions and keep things flowing."),
                    subtitle: format!("{lead} I'll handle the transitions and keep things flowing."),
                },
                ScriptTemplate {
                    key: "preview-3",
                    speech: format!("{lead} Soundcheck's good. Let's get into it."),
                    subtitle: format!("{lead} Soundcheck's good. Let's get into it."),
                },
            ],
            DjAnnounceReason::ColdOpen => {
                if track.is_some() {
                    vec![
                        ScriptTemplate {
                            key: "open-1",
                            speech: format!("{lead} Starting with {pair_comma}."),
                            subtitle: format!("{lead} Starting with {pair_comma}."),
                        },
                        ScriptTemplate {
                            key: "open-2",
                            speech: format!("{lead} First up, {pair_on}."),
                            subtitle: format!("{lead} First up, {pair_on}."),
                        },
                        ScriptTemplate {
                            key: "open-3",
                            speech: format!("{lead} Opening with {pair_with}."),
                            subtitle: format!("{lead} Opening with {pair_with}."),
                        },
                        ScriptTemplate {
                            key: "open-4",
                            speech: format!("{lead} Got {lane} lined up. {pair_comma} first."),
                            subtitle: format!("{lead} Got {lane} lined up. {pair_comma} first."),
                        },
                    ]
                } else {
                    vec![ScriptTemplate {
                        key: "open-empty",
                        speech: format!("{lead} Hit play whenever you're ready."),
                        subtitle: format!("{lead} Hit play whenever you're ready."),
                    }]
                }
            }
            DjAnnounceReason::SkipRecalibrate => vec![
                ScriptTemplate {
                    key: "recal-1",
                    speech: format!("Got you. Switching it up with {pair_comma}."),
                    subtitle: format!("Got you. Switching it up with {pair_comma}."),
                },
                ScriptTemplate {
                    key: "recal-2",
                    speech: format!("Alright, trying a different angle. Here's {pair_with}."),
                    subtitle: format!("Alright, trying a different angle. Here's {pair_with}."),
                },
                ScriptTemplate {
                    key: "recal-3",
                    speech: format!("Switching directions. {lead_target} up first."),
                    subtitle: format!("Switching directions. {lead_target} up first."),
                },
            ],
            DjAnnounceReason::VibeSwitch => vec![
                ScriptTemplate {
                    key: "switch-1",
                    speech: format!("Switching it up. {lane}, starting with {pair_on}."),
                    subtitle: format!("Switching it up. {lane}, starting with {pair_on}."),
                },
                ScriptTemplate {
                    key: "switch-2",
                    speech: format!("Taking it somewhere else. {lane}, {lead_target} first."),
                    subtitle: format!("Taking it somewhere else. {lane}, {lead_target} first."),
                },
                ScriptTemplate {
                    key: "switch-3",
                    speech: format!("New vibe next. Here's {pair_with}."),
                    subtitle: format!("New vibe next. Here's {pair_with}."),
                },
            ],
            DjAnnounceReason::DiscoveryExpand => vec![
                ScriptTemplate {
                    key: "disc-1",
                    speech: format!("Pulled a few fresh ones into your queue. Up next, {pair_comma}."),
                    subtitle: format!("Pulled a few fresh ones into your queue. Up next, {pair_comma}."),
                },
                ScriptTemplate {
                    key: "disc-2",
                    speech: format!("Added a few tracks I don't think you've heard. Listen out for {pair_on}."),
                    subtitle: format!("Added a few tracks I don't think you've heard. Listen out for {pair_on}."),
                },
                ScriptTemplate {
                    key: "disc-3",
                    speech: format!("Something new in the mix. {lead_target} up first."),
                    subtitle: format!("Something new in the mix. {lead_target} up first."),
                },
            ],
            DjAnnounceReason::SetTransition => {
                let mut list = match archetype {
                    DjArchetype::Warmup => vec![
                        ScriptTemplate {
                            key: "trans-warm-1",
                            speech: format!("Easing it back. Next up, {pair_comma}."),
                            subtitle: format!("Easing it back. Next up, {pair_comma}."),
                        },
                        ScriptTemplate {
                            key: "trans-warm-2",
                            speech: format!("Keeping it mellow with {pair_with}."),
                            subtitle: format!("Keeping it mellow with {pair_with}."),
                        },
                        ScriptTemplate {
                            key: "trans-warm-3",
                            speech: format!("More of those easy vibes. Here's {pair_on}."),
                            subtitle: format!("More of those easy vibes. Here's {pair_on}."),
                        },
                        ScriptTemplate {
                            key: "trans-warm-4",
                            speech: format!("Keeping things calm right here, {pair_comma}."),
                            subtitle: format!("Keeping things calm right here, {pair_comma}."),
                        },
                        ScriptTemplate {
                            key: "trans-warm-5",
                            speech: format!("A slower pick next, {pair_with}."),
                            subtitle: format!("A slower pick next, {pair_with}."),
                        },
                        ScriptTemplate {
                            key: "trans-warm-6",
                            speech: format!("Taking it easy with {pair_on}."),
                            subtitle: format!("Taking it easy with {pair_on}."),
                        },
                        ScriptTemplate {
                            key: "trans-warm-7",
                            speech: format!("Up next, {lead_target}."),
                            subtitle: format!("Up next, {lead_target}."),
                        },
                        ScriptTemplate {
                            key: "trans-warm-8",
                            speech: format!("Rolling smoothly into {pair_comma}."),
                            subtitle: format!("Rolling smoothly into {pair_comma}."),
                        },
                    ],
                    DjArchetype::PeakEnergy => vec![
                        ScriptTemplate {
                            key: "trans-peak-1",
                            speech: format!("Picking the pace up. Here's {pair_with}."),
                            subtitle: format!("Picking the pace up. Here's {pair_with}."),
                        },
                        ScriptTemplate {
                            key: "trans-peak-2",
                            speech: format!("Keeping it moving with {lead_target}."),
                            subtitle: format!("Keeping it moving with {lead_target}."),
                        },
                        ScriptTemplate {
                            key: "trans-peak-3",
                            speech: format!("Turning it up a bit. {pair_on} next."),
                            subtitle: format!("Turning it up a bit. {pair_on} next."),
                        },
                        ScriptTemplate {
                            key: "trans-peak-4",
                            speech: format!("A faster one next, {pair_comma}."),
                            subtitle: format!("A faster one next, {pair_comma}."),
                        },
                        ScriptTemplate {
                            key: "trans-peak-5",
                            speech: format!("Keeping the energy up with {pair_with}."),
                            subtitle: format!("Keeping the energy up with {pair_with}."),
                        },
                        ScriptTemplate {
                            key: "trans-peak-6",
                            speech: format!("Straight into {pair_on}."),
                            subtitle: format!("Straight into {pair_on}."),
                        },
                        ScriptTemplate {
                            key: "trans-peak-7",
                            speech: format!("More of that energy, {pair_comma}."),
                            subtitle: format!("More of that energy, {pair_comma}."),
                        },
                        ScriptTemplate {
                            key: "trans-peak-8",
                            speech: format!("Keeping things quick, {lead_target} next."),
                            subtitle: format!("Keeping things quick, {lead_target} next."),
                        },
                    ],
                    DjArchetype::DeepFlow => vec![
                        ScriptTemplate {
                            key: "trans-deep-1",
                            speech: format!("More of those type of vibes. Next up, {pair_comma}."),
                            subtitle: format!("More of those type of vibes. Next up, {pair_comma}."),
                        },
                        ScriptTemplate {
                            key: "trans-deep-2",
                            speech: format!("Staying in this pocket with {pair_with}."),
                            subtitle: format!("Staying in this pocket with {pair_with}."),
                        },
                        ScriptTemplate {
                            key: "trans-deep-3",
                            speech: format!("Keeping it steady, {lead_target} next."),
                            subtitle: format!("Keeping it steady, {lead_target} next."),
                        },
                        ScriptTemplate {
                            key: "trans-deep-4",
                            speech: format!("Same lane right here, {pair_on}."),
                            subtitle: format!("Same lane right here, {pair_on}."),
                        },
                        ScriptTemplate {
                            key: "trans-deep-5",
                            speech: format!("Continuing the run with {pair_comma}."),
                            subtitle: format!("Continuing the run with {pair_comma}."),
                        },
                        ScriptTemplate {
                            key: "trans-deep-6",
                            speech: format!("Smooth handoff to {pair_with}."),
                            subtitle: format!("Smooth handoff to {pair_with}."),
                        },
                        ScriptTemplate {
                            key: "trans-deep-7",
                            speech: format!("Keeping the groove rolling, {pair_on}."),
                            subtitle: format!("Keeping the groove rolling, {pair_on}."),
                        },
                        ScriptTemplate {
                            key: "trans-deep-8",
                            speech: format!("Right along the same lines, {pair_comma}."),
                            subtitle: format!("Right along the same lines, {pair_comma}."),
                        },
                    ],
                    DjArchetype::Discovery => vec![
                        ScriptTemplate {
                            key: "trans-disc-1",
                            speech: format!("Something fresh next. Take a listen to {pair_on}."),
                            subtitle: format!("Something fresh next. Take a listen to {pair_on}."),
                        },
                        ScriptTemplate {
                            key: "trans-disc-2",
                            speech: format!("Different pick coming up, {pair_comma}."),
                            subtitle: format!("Different pick coming up, {pair_comma}."),
                        },
                        ScriptTemplate {
                            key: "trans-disc-3",
                            speech: format!("Mixing it up with {pair_with}."),
                            subtitle: format!("Mixing it up with {pair_with}."),
                        },
                        ScriptTemplate {
                            key: "trans-disc-4",
                            speech: format!("Something new in the queue, {pair_comma}."),
                            subtitle: format!("Something new in the queue, {pair_comma}."),
                        },
                        ScriptTemplate {
                            key: "trans-disc-5",
                            speech: format!("A fresh angle here, {pair_on}."),
                            subtitle: format!("A fresh angle here, {pair_on}."),
                        },
                        ScriptTemplate {
                            key: "trans-disc-6",
                            speech: format!("Trying something new next, {lead_target}."),
                            subtitle: format!("Trying something new next, {lead_target}."),
                        },
                        ScriptTemplate {
                            key: "trans-disc-7",
                            speech: format!("See what you think of {pair_with}."),
                            subtitle: format!("See what you think of {pair_with}."),
                        },
                        ScriptTemplate {
                            key: "trans-disc-8",
                            speech: format!("Switching things up with {pair_comma}."),
                            subtitle: format!("Switching things up with {pair_comma}."),
                        },
                    ],
                };
                if let Some(t) = track {
                    if let Some(genre) = clean_genre_for_dj_speech(t) {
                        list.push(ScriptTemplate {
                            key: "std-ctx-genre-1",
                            speech: format!("More {genre} next, {pair_comma}."),
                            subtitle: format!("More {genre} next, {pair_comma}."),
                        });
                    }
                    if let Some(year) = extract_release_year_for_dj(t) {
                        list.push(ScriptTemplate {
                            key: "std-ctx-year-1",
                            speech: format!("One from {year}, {pair_with}."),
                            subtitle: format!("One from {year}, {pair_with}."),
                        });
                    }
                }
                list
            }
        }
        };

        let mut rng = rand::rng();
        let chosen_idx = self.choose_template_index(&templates, &mut rng);
        let chosen = &templates[chosen_idx];
        self.recent_keys.push_back(chosen.key);
        while self.recent_keys.len() > RECENT_KEYS_LIMIT {
            self.recent_keys.pop_front();
        }

        DjScriptLine {
            speech_text: normalize_for_speech(&chosen.speech),
            subtitle: sanitize_subtitle(&chosen.subtitle),
            back_announce: None,
        }
    }

    pub fn build_chapter_line(
        &mut self,
        chapter: &crate::dj_radio::DjChapterKind,
        is_user_skip: bool,
        voice: DjVoiceId,
        first_track: Option<&Track>,
        hour_0_to_23: u8,
    ) -> DjScriptLine {
        self.build_chapter_line_with_context(
            chapter,
            is_user_skip,
            false,
            voice,
            None,
            first_track,
            hour_0_to_23,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build_chapter_line_with_context(
        &mut self,
        chapter: &crate::dj_radio::DjChapterKind,
        is_user_skip: bool,
        is_session_open: bool,
        voice: DjVoiceId,
        prev_track: Option<&Track>,
        first_track: Option<&Track>,
        hour_0_to_23: u8,
    ) -> DjScriptLine {
        use crate::dj_radio::DjChapterKind;
        let daypart = DjDaypart::from_hour(hour_0_to_23);
        let host = voice.host_name();

        let raw_artist = first_track.map(Track::artist_name).unwrap_or("");
        let raw_title = first_track.map(|t| t.title.as_str()).unwrap_or("");
        let artist_speech = clean_artist_for_dj_speech(raw_artist);
        let title_speech = if raw_title.trim().is_empty() {
            "this one".to_string()
        } else {
            clean_title_for_dj_speech(raw_title, raw_artist)
        };
        let lead_name = artist_speech.clone().unwrap_or_else(|| title_speech.clone());

        let mut rng = rand::rng();

        // Beat 1: casual back-announce outro (when transitioning naturally across artists)
        // or a short session opener when first starting DJ Radio.
        let prev_artist_speech = prev_track
            .map(Track::artist_name)
            .and_then(clean_artist_for_dj_speech);
        let different_artist = match (&prev_artist_speech, &artist_speech) {
            (Some(pa), Some(na)) => !pa.eq_ignore_ascii_case(na),
            (Some(_), None) => true,
            _ => false,
        };
        let back_announce: Option<String> = if !is_user_skip
            && different_artist
            && let Some(prev_artist) = prev_artist_speech
        {
            let ba_templates = vec![
                ScriptTemplate {
                    key: "ba-1",
                    speech: format!("Finished it strong with {prev_artist}."),
                    subtitle: format!("Finished it strong with {prev_artist}."),
                },
                ScriptTemplate {
                    key: "ba-2",
                    speech: format!("Props to {prev_artist} for that one."),
                    subtitle: format!("Props to {prev_artist} for that one."),
                },
                ScriptTemplate {
                    key: "ba-3",
                    speech: format!("You just heard {prev_artist}."),
                    subtitle: format!("You just heard {prev_artist}."),
                },
                ScriptTemplate {
                    key: "ba-4",
                    speech: format!("Closing that one with {prev_artist}."),
                    subtitle: format!("Closing that one with {prev_artist}."),
                },
                ScriptTemplate {
                    key: "ba-5",
                    speech: format!("That was {prev_artist}."),
                    subtitle: format!("That was {prev_artist}."),
                },
                ScriptTemplate {
                    key: "ba-6",
                    speech: format!("Shoutout to {prev_artist} on that last one."),
                    subtitle: format!("Shoutout to {prev_artist} on that last one."),
                },
            ];
            let ba_idx = self.choose_template_index(&ba_templates, &mut rng);
            let ba_chosen = &ba_templates[ba_idx];
            self.recent_keys.push_back(ba_chosen.key);
            while self.recent_keys.len() > RECENT_KEYS_LIMIT {
                self.recent_keys.pop_front();
            }
            Some(ba_chosen.speech.clone())
        } else if is_session_open && prev_track.is_none() {
            let so_templates = vec![
                ScriptTemplate {
                    key: "so-1",
                    speech: "Hey, what's going on.".to_string(),
                    subtitle: "Hey, what's going on.".to_string(),
                },
                ScriptTemplate {
                    key: "so-2",
                    speech: format!("Hey, {host} here."),
                    subtitle: format!("Hey, {host} here."),
                },
                ScriptTemplate {
                    key: "so-3",
                    speech: format!("{}, {host} here.", daypart.lead_greeting(host)),
                    subtitle: format!("{}, {host} here.", daypart.lead_greeting(host)),
                },
                ScriptTemplate {
                    key: "so-4",
                    speech: "Hey, good to have you back.".to_string(),
                    subtitle: "Hey, good to have you back.".to_string(),
                },
            ];
            let so_idx = self.choose_template_index(&so_templates, &mut rng);
            let so_chosen = &so_templates[so_idx];
            self.recent_keys.push_back(so_chosen.key);
            while self.recent_keys.len() > RECENT_KEYS_LIMIT {
                self.recent_keys.pop_front();
            }
            Some(so_chosen.speech.clone())
        } else {
            None
        };

        // Beat 2: short, dry, artist-first forward-announce (Spotify DJ X style).
        let templates: Vec<ScriptTemplate> = match chapter {
            DjChapterKind::GenreSpotlight { genre } => {
                if is_user_skip {
                    vec![
                        ScriptTemplate {
                            key: "ch-genre-skip-1",
                            speech: format!("Switching it up. Some {genre} next, {lead_name} up first."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-genre-skip-2",
                            speech: format!("Alright, let's go {genre}. Starting with {lead_name}."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-genre-skip-3",
                            speech: format!("Got you. Moving into {genre}, {lead_name} kicking things off."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-genre-skip-4",
                            speech: format!("Different direction. Some {genre} here, starting with {lead_name}."),
                            subtitle: String::new(),
                        },
                    ]
                } else {
                    vec![
                        ScriptTemplate {
                            key: "ch-genre-auto-1",
                            speech: format!("Next, one of your top genres. {lead_name} kicking things off."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-genre-auto-2",
                            speech: format!("Got some {genre} lined up next. {lead_name} up first."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-genre-auto-3",
                            speech: format!("Heading into some {genre}. Starting with {lead_name}."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-genre-auto-4",
                            speech: format!("More of that {genre} vibe coming up. This is {lead_name} first."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-genre-auto-5",
                            speech: format!("Keeping it in {genre} for a few. {lead_name} leading it off."),
                            subtitle: String::new(),
                        },
                    ]
                }
            }
            DjChapterKind::HeavyRotation => {
                if is_user_skip {
                    vec![
                        ScriptTemplate {
                            key: "ch-heavy-skip-1",
                            speech: format!("Alright, going straight to your favorites. {lead_name} up first."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-heavy-skip-2",
                            speech: format!("Switching to the ones you know best. Starting with {lead_name}."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-heavy-skip-3",
                            speech: format!("Got you. Back to your heavy rotation, {lead_name} kicking things off."),
                            subtitle: String::new(),
                        },
                    ]
                } else {
                    vec![
                        ScriptTemplate {
                            key: "ch-heavy-auto-1",
                            speech: format!("Coming up, a few tracks you've had on repeat. {lead_name} up first."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-heavy-auto-2",
                            speech: format!("Some of your favorites next. Starting with {lead_name}."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-heavy-auto-3",
                            speech: format!("Back to the ones you keep coming back to. {lead_name} kicking things off."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-heavy-auto-4",
                            speech: format!("A few heavy hitters from your library. This is {lead_name} first."),
                            subtitle: String::new(),
                        },
                    ]
                }
            }
            DjChapterKind::Throwbacks => {
                if is_user_skip {
                    vec![
                        ScriptTemplate {
                            key: "ch-throw-skip-1",
                            speech: format!("Alright, let's reach back a bit. Starting with {lead_name}."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-throw-skip-2",
                            speech: format!("Switching to some older picks from your library. {lead_name} up first."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-throw-skip-3",
                            speech: format!("Got you. Dusting off a few older ones, {lead_name} first."),
                            subtitle: String::new(),
                        },
                    ]
                } else {
                    vec![
                        ScriptTemplate {
                            key: "ch-throw-auto-1",
                            speech: format!("Up now, got some songs from recent years, starting with {lead_name}."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-throw-auto-2",
                            speech: format!("Digging back into your library for a few. {lead_name} up first."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-throw-auto-3",
                            speech: format!("Some older ones you haven't spun in a while. This is {lead_name} first."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-throw-auto-4",
                            speech: format!("Taking it back a bit. {lead_name} kicking things off."),
                            subtitle: String::new(),
                        },
                    ]
                }
            }
            DjChapterKind::ArtistSpotlight { artist } => {
                let clean_spot = clean_artist_for_dj_speech(artist);
                let label = clean_spot.as_deref().unwrap_or("this artist");
                if is_user_skip {
                    vec![
                        ScriptTemplate {
                            key: "ch-art-skip-1",
                            speech: format!("Alright, locking in on {label} for a few."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-art-skip-2",
                            speech: format!("Got you. A quick run from {label} coming up."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-art-skip-3",
                            speech: format!("Switching over to {label}. Take a listen."),
                            subtitle: String::new(),
                        },
                    ]
                } else {
                    vec![
                        ScriptTemplate {
                            key: "ch-art-auto-1",
                            speech: format!("Coming up, a few tracks from {label}. Take a listen."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-art-auto-2",
                            speech: format!("Next, spending a couple songs with {label}."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-art-auto-3",
                            speech: format!("Putting {label} in the spotlight for the next few."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-art-auto-4",
                            speech: format!("Lining up a short run from {label}. Starting with {title_speech}."),
                            subtitle: String::new(),
                        },
                    ]
                }
            }
            DjChapterKind::FreshDiscovery { .. } => {
                if is_user_skip {
                    vec![
                        ScriptTemplate {
                            key: "ch-disc-skip-1",
                            speech: format!("Alright, let's try something you haven't heard. {lead_name} up first."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-disc-skip-2",
                            speech: format!("Got you. Pulling some fresh finds, this is {lead_name} first."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-disc-skip-3",
                            speech: format!("Switching to new music. {lead_name} kicking things off."),
                            subtitle: String::new(),
                        },
                    ]
                } else {
                    vec![
                        ScriptTemplate {
                            key: "ch-disc-auto-1",
                            speech: format!("Now some stuff I don't think you've heard. This is {lead_name} first."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-disc-auto-2",
                            speech: format!("Next up, a few fresh finds I pulled for you. {lead_name} kicking things off."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-disc-auto-3",
                            speech: format!("Got some new names matching your vibe. Starting with {lead_name}."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-disc-auto-4",
                            speech: format!("Something outside your library next. {lead_name} up first."),
                            subtitle: String::new(),
                        },
                    ]
                }
            }
            DjChapterKind::FromYourFeed => {
                if is_user_skip {
                    vec![
                        ScriptTemplate {
                            key: "ch-feed-skip-1",
                            speech: format!("Alright, checking your feed next. {lead_name} up first."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-feed-skip-2",
                            speech: format!("Got you. Jumping into recent drops, starting with {lead_name}."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-feed-skip-3",
                            speech: format!("Switching over to your feed. {lead_name} kicking things off."),
                            subtitle: String::new(),
                        },
                    ]
                } else {
                    vec![
                        ScriptTemplate {
                            key: "ch-feed-auto-1",
                            speech: format!("Next, a few recent drops from your feed. {lead_name} up first."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-feed-auto-2",
                            speech: format!("Seeing what people you follow put out lately. Starting with {lead_name}."),
                            subtitle: String::new(),
                        },
                        ScriptTemplate {
                            key: "ch-feed-auto-3",
                            speech: format!("Fresh uploads from your feed coming up. This is {lead_name} first."),
                            subtitle: String::new(),
                        },
                    ]
                }
            }
            DjChapterKind::EnergySet { archetype } => match (archetype, is_user_skip) {
                (DjArchetype::Warmup, false) => vec![
                    ScriptTemplate {
                        key: "ch-eng-warm-1",
                        speech: format!("Easing it back a bit for the next few. {lead_name} up first."),
                        subtitle: String::new(),
                    },
                    ScriptTemplate {
                        key: "ch-eng-warm-2",
                        speech: format!("A few laid-back ones coming up. Starting with {lead_name}."),
                        subtitle: String::new(),
                    },
                    ScriptTemplate {
                        key: "ch-eng-warm-3",
                        speech: format!("More of those mellow vibes. Take a listen, {lead_name} first."),
                        subtitle: String::new(),
                    },
                ],
                (DjArchetype::Warmup, true) => vec![
                    ScriptTemplate {
                        key: "ch-eng-warm-s1",
                        speech: format!("Alright, easing it back a bit. {lead_name} up first."),
                        subtitle: String::new(),
                    },
                    ScriptTemplate {
                        key: "ch-eng-warm-s2",
                        speech: format!("Got you. Something calmer next, starting with {lead_name}."),
                        subtitle: String::new(),
                    },
                ],
                (DjArchetype::PeakEnergy, false) => vec![
                    ScriptTemplate {
                        key: "ch-eng-peak-1",
                        speech: format!("Turning the pace up for a few. {lead_name} kicking things off."),
                        subtitle: String::new(),
                    },
                    ScriptTemplate {
                        key: "ch-eng-peak-2",
                        speech: format!("Got some faster ones grouped together. {lead_name} up first."),
                        subtitle: String::new(),
                    },
                    ScriptTemplate {
                        key: "ch-eng-peak-3",
                        speech: format!("Picking up the energy next. Starting with {lead_name}."),
                        subtitle: String::new(),
                    },
                ],
                (DjArchetype::PeakEnergy, true) => vec![
                    ScriptTemplate {
                        key: "ch-eng-peak-s1",
                        speech: format!("Alright, turning the pace up. {lead_name} kicking things off."),
                        subtitle: String::new(),
                    },
                    ScriptTemplate {
                        key: "ch-eng-peak-s2",
                        speech: format!("Got you. Faster ones next, {lead_name} up first."),
                        subtitle: String::new(),
                    },
                ],
                (DjArchetype::DeepFlow, false) => vec![
                    ScriptTemplate {
                        key: "ch-eng-deep-1",
                        speech: format!("Coming up, a few artists I've grouped together. {lead_name} up first."),
                        subtitle: String::new(),
                    },
                    ScriptTemplate {
                        key: "ch-eng-deep-2",
                        speech: format!("More of those type of vibes. {lead_name} kicking things off."),
                        subtitle: String::new(),
                    },
                    ScriptTemplate {
                        key: "ch-eng-deep-3",
                        speech: format!("Keeping the groove steady for a few. Starting with {lead_name}."),
                        subtitle: String::new(),
                    },
                ],
                (DjArchetype::DeepFlow, true) => vec![
                    ScriptTemplate {
                        key: "ch-eng-deep-s1",
                        speech: format!("Alright, locking into a steady run. {lead_name} up first."),
                        subtitle: String::new(),
                    },
                    ScriptTemplate {
                        key: "ch-eng-deep-s2",
                        speech: format!("Got you. A few artists grouped together, starting with {lead_name}."),
                        subtitle: String::new(),
                    },
                ],
                (DjArchetype::Discovery, false) => vec![
                    ScriptTemplate {
                        key: "ch-eng-disc-1",
                        speech: format!("Mixing things up for the next few. This is {lead_name} first."),
                        subtitle: String::new(),
                    },
                    ScriptTemplate {
                        key: "ch-eng-disc-2",
                        speech: format!("A few different lanes grouped together. {lead_name} up first."),
                        subtitle: String::new(),
                    },
                    ScriptTemplate {
                        key: "ch-eng-disc-3",
                        speech: format!("Switching gears for a couple tracks. Starting with {lead_name}."),
                        subtitle: String::new(),
                    },
                ],
                (DjArchetype::Discovery, true) => vec![
                    ScriptTemplate {
                        key: "ch-eng-disc-s1",
                        speech: format!("Alright, mixing it up. {lead_name} up first."),
                        subtitle: String::new(),
                    },
                    ScriptTemplate {
                        key: "ch-eng-disc-s2",
                        speech: format!("Got you. A wildcard run, starting with {lead_name}."),
                        subtitle: String::new(),
                    },
                ],
            },
            DjChapterKind::CustomPrompt { query } => {
                let norm_prompt = normalize_for_speech(query);
                let clean_prompt = if norm_prompt.is_empty() {
                    "that vibe".to_string()
                } else {
                    truncate_on_word(&norm_prompt, 42)
                };
                vec![
                    ScriptTemplate {
                        key: "ch-prompt-1",
                        speech: format!("Got you. Putting together some {clean_prompt} right now. {lead_name} up first."),
                        subtitle: String::new(),
                    },
                    ScriptTemplate {
                        key: "ch-prompt-2",
                        speech: format!("Alright, pulling up {clean_prompt}. Starting with {lead_name}."),
                        subtitle: String::new(),
                    },
                    ScriptTemplate {
                        key: "ch-prompt-3",
                        speech: format!("On it. Here's some {clean_prompt}, {lead_name} kicking things off."),
                        subtitle: String::new(),
                    },
                    ScriptTemplate {
                        key: "ch-prompt-4",
                        speech: format!("Say less. Dialing in {clean_prompt}, this is {lead_name} first."),
                        subtitle: String::new(),
                    },
                ]
            }
        };

        let chosen_idx = self.choose_template_index(&templates, &mut rng);
        let chosen = &templates[chosen_idx];
        self.recent_keys.push_back(chosen.key);
        while self.recent_keys.len() > RECENT_KEYS_LIMIT {
            self.recent_keys.pop_front();
        }

        let intro_clean = sanitize_subtitle(&chosen.speech);
        let back_clean = back_announce.map(|b| sanitize_subtitle(&b));
        let combined_speech = match &back_clean {
            Some(b) => format!("{b} {}", chosen.speech),
            None => chosen.speech.clone(),
        };

        DjScriptLine {
            speech_text: normalize_for_speech(&combined_speech),
            subtitle: intro_clean,
            back_announce: back_clean,
        }
    }
}

fn format_genre_display(raw: &str) -> String {
    raw.split_whitespace()
        .enumerate()
        .map(|(idx, tok)| {
            tok.split('-')
                .map(|part| {
                    let low = part.to_ascii_lowercase();
                    let up = part.to_ascii_uppercase();
                    if idx > 0 && matches!(low.as_str(), "and" | "of" | "in" | "n" | "or") {
                        low
                    } else if matches!(
                        up.as_str(),
                        "EDM" | "UKG" | "IDM" | "EBM" | "BPM" | "R&B" | "DNB" | "OST" | "VIP"
                    ) {
                        up
                    } else if part.chars().count() > 3
                        && part
                            .chars()
                            .filter(|c| c.is_alphabetic())
                            .all(|c| c.is_uppercase())
                    {
                        let mut chars = part.chars();
                        match chars.next() {
                            Some(first) => {
                                first.to_uppercase().to_string()
                                    + &chars.as_str().to_lowercase()
                            }
                            None => String::new(),
                        }
                    } else {
                        let mut chars = part.chars();
                        match chars.next() {
                            Some(first) => first.to_uppercase().to_string() + chars.as_str(),
                            None => String::new(),
                        }
                    }
                })
                .collect::<Vec<_>>()
                .join("-")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn clean_genre_for_dj_speech(track: &Track) -> Option<String> {
    let raw = track.genre.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    let mut s = strip_urls(raw);
    s = strip_emojis(&s);
    s = strip_hashtags(&s);
    s = s.replace('#', " ");
    let low = collapse_ws(&s).to_ascii_lowercase();
    let normalized = match low.as_str() {
        "dnb" | "d&b" | "drum & bass" | "drum and bass" => "Drum and Bass".to_string(),
        "r&b & soul" | "r&b" | "r&b/soul" => "R and B".to_string(),
        "hip-hop & rap" | "hip hop & rap" | "hip-hop/rap" => "Hip-Hop".to_string(),
        "lofi" | "lo-fi" => "Lo-Fi".to_string(),
        "edm" => "Electronic".to_string(),
        _ => format_genre_display(&collapse_ws(&s.replace('&', " and "))),
    };
    let lower_norm = normalized.to_ascii_lowercase();
    if matches!(
        lower_norm.as_str(),
        "none"
            | "other"
            | "unknown"
            | "misc"
            | "custom"
            | "music"
            | "audio"
            | "sound"
            | "podcast"
            | "audiobooks"
            | "speech"
            | "entertainment"
    ) {
        return None;
    }
    let char_len = normalized.chars().count();
    if !(3..=24).contains(&char_len) || normalized.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    if !is_artist_pronounceable(&normalized) {
        return None;
    }
    Some(normalized)
}

pub fn extract_release_year_for_dj(track: &Track) -> Option<u32> {
    for candidate in [
        track.release_date.as_deref(),
        track.display_date.as_deref(),
        track.created_at.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        let trimmed = candidate.trim();
        let bytes = trimmed.as_bytes();
        if bytes.len() >= 4
            && bytes[..4].iter().all(|b| b.is_ascii_digit())
            && let Ok(year) = trimmed[..4].parse::<u32>()
            && (1990..=2024).contains(&year)
        {
            return Some(year);
        }
    }
    None
}

fn is_underground_gem(track: &Track) -> bool {
    track
        .playback_count
        .is_some_and(|c| (50..=15_000).contains(&c))
}

fn is_long_journey(track: &Track) -> bool {
    track.duration >= 330_000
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

    #[test]
    fn ben_script_generator_uses_relaxed_english_lines_without_immediate_repeats() {
        let mut script_gen = DjScriptGenerator::new();
        let tr = sample_track("Solar System [FREE DL]", "Sub Focus");
        let open = script_gen.build_line(
            DjAnnounceReason::ColdOpen,
            DjArchetype::DeepFlow,
            DjVoiceId::Ben,
            Some(&tr),
            23,
        );
        assert!(open.speech_text.contains("Ben"));
        assert!(!open.speech_text.contains(" — "));
        assert!(open.subtitle.chars().count() <= 140);

        let mut previews = std::collections::HashSet::new();
        for _ in 0..3 {
            let line = script_gen.build_line(
                DjAnnounceReason::VoicePreview,
                DjArchetype::Warmup,
                DjVoiceId::Ben,
                Some(&tr),
                12,
            );
            assert!(line.speech_text.contains("Ben"));
            previews.insert(line.speech_text);
        }
        assert_eq!(previews.len(), 3);
    }

    #[test]
    fn lru_anti_repeat_cycles_full_pool_and_never_repeats_back_to_back() {
        let mut script_gen = DjScriptGenerator::new();
        let tr = sample_track("Solar System", "Sub Focus");

        let mut first_15 = std::collections::HashSet::new();
        let mut prev = String::new();
        for i in 0..30 {
            let line = script_gen.build_line(
                DjAnnounceReason::SetTransition,
                DjArchetype::DeepFlow,
                DjVoiceId::Ben,
                Some(&tr),
                15,
            );
            assert!(
                !line.speech_text.to_lowercase().contains("fits like a glove"),
                "retired catchphrase reappeared: {}",
                line.speech_text
            );
            if i < 15 {
                first_15.insert(line.speech_text.clone());
            }
            if !prev.is_empty() {
                assert_ne!(
                    prev, line.speech_text,
                    "back-to-back repeat at step {i}: {}",
                    line.speech_text
                );
            }
            prev = line.speech_text;
        }
        assert_eq!(
            first_15.len(),
            15,
            "expected all 15 core DeepFlow transitions before any reuse"
        );

        let mut preview_gen = DjScriptGenerator::new();
        let mut first_5 = std::collections::HashSet::new();
        let mut prev_p = String::new();
        for i in 0..20 {
            let line = preview_gen.build_line(
                DjAnnounceReason::VoicePreview,
                DjArchetype::DeepFlow,
                DjVoiceId::Ben,
                Some(&tr),
                15,
            );
            if i < 5 {
                first_5.insert(line.speech_text.clone());
            }
            if !prev_p.is_empty() {
                assert_ne!(
                    prev_p, line.speech_text,
                    "back-to-back VoicePreview repeat at step {i}: {}",
                    line.speech_text
                );
            }
            prev_p = line.speech_text;
        }
        assert_eq!(first_5.len(), 5, "expected 5 distinct VoicePreview lines");
    }

    #[test]
    fn context_metadata_helpers_sanitize_genre_and_year() {
        let mut tr = sample_track("Night Pulse", "Sub Focus");
        tr.genre = Some("Drum & Bass".to_string());
        assert_eq!(
            clean_genre_for_dj_speech(&tr),
            Some("Drum and Bass".to_string())
        );
        tr.genre = Some("Electronic".to_string());
        assert_eq!(
            clean_genre_for_dj_speech(&tr),
            Some("Electronic".to_string())
        );
        tr.genre = Some("Hip-Hop & Rap".to_string());
        assert_eq!(clean_genre_for_dj_speech(&tr), Some("Hip-Hop".to_string()));
        tr.genre = Some("hardtekk".to_string());
        assert_eq!(clean_genre_for_dj_speech(&tr), Some("Hardtekk".to_string()));
        tr.genre = Some("frenchcore".to_string());
        assert_eq!(
            clean_genre_for_dj_speech(&tr),
            Some("Frenchcore".to_string())
        );
        tr.genre = Some("Dance & EDM".to_string());
        assert_eq!(
            clean_genre_for_dj_speech(&tr),
            Some("Dance and EDM".to_string())
        );
        tr.genre = Some("TECHNO".to_string());
        assert_eq!(clean_genre_for_dj_speech(&tr), Some("Techno".to_string()));
        tr.genre = Some("deep house".to_string());
        assert_eq!(
            clean_genre_for_dj_speech(&tr),
            Some("Deep House".to_string())
        );
        for bad in ["None", "Unknown", "https://spam.example", "x9999", ""] {
            tr.genre = Some(bad.to_string());
            assert_eq!(clean_genre_for_dj_speech(&tr), None, "should reject {bad:?}");
        }

        tr.release_date = Some("2019-07-12T00:00:00Z".to_string());
        assert_eq!(extract_release_year_for_dj(&tr), Some(2019));
        tr.release_date = Some("2026-01-01".to_string());
        tr.display_date = None;
        tr.created_at = Some("".to_string());
        assert_eq!(extract_release_year_for_dj(&tr), None);

        tr.genre = Some("Electronic".to_string());
        tr.created_at = Some("2019-05-01".to_string());
        tr.release_date = None;
        let mut script_gen = DjScriptGenerator::new();
        let mut saw_spoken_year = false;
        for _ in 0..25 {
            let line = script_gen.build_line(
                DjAnnounceReason::SetTransition,
                DjArchetype::DeepFlow,
                DjVoiceId::Ben,
                Some(&tr),
                15,
            );
            assert!(!line.speech_text.contains("https://"));
            if line.speech_text.contains("twenty nineteen") {
                saw_spoken_year = true;
            }
        }
        assert!(saw_spoken_year, "expected context line with spoken year");
    }

    #[test]
    fn chapter_back_announce_adds_outro_beat_and_skips_same_artist_or_user_skip() {
        use crate::dj_radio::DjChapterKind;
        let mut script_gen = DjScriptGenerator::new();
        let prev = sample_track("Track A", "Pashanim");
        let next = sample_track("Track B [FREE DL]", "Sampagne");

        let line = script_gen.build_chapter_line_with_context(
            &DjChapterKind::GenreSpotlight {
                genre: "Hip-Hop".to_string(),
            },
            false,
            false,
            DjVoiceId::Ben,
            Some(&prev),
            Some(&next),
            19,
        );
        let back = line.back_announce.as_deref().expect("expected back-announce");
        assert!(back.contains("Pashanim"));
        assert!(line.speech_text.starts_with(back));
        assert!(line.subtitle.contains("Sampagne"));
        assert!(!line.speech_text.contains(" — "));
        assert!(!line.speech_text.contains('!'));
        assert!(!line.speech_text.to_lowercase().contains("track b"));

        // Same artist must NOT emit a redundant back-announce.
        let same_next = sample_track("Track C", "Pashanim");
        let same_line = script_gen.build_chapter_line_with_context(
            &DjChapterKind::HeavyRotation,
            false,
            false,
            DjVoiceId::Ben,
            Some(&prev),
            Some(&same_next),
            19,
        );
        assert!(same_line.back_announce.is_none());

        // User skip must NOT back-announce the track the user skipped.
        let skip_line = script_gen.build_chapter_line_with_context(
            &DjChapterKind::Throwbacks,
            true,
            false,
            DjVoiceId::Ben,
            Some(&prev),
            Some(&next),
            19,
        );
        assert!(skip_line.back_announce.is_none());
    }

    #[test]
    fn chapter_session_open_emits_casual_opener_and_custom_prompt_lines() {
        use crate::dj_radio::DjChapterKind;
        let mut script_gen = DjScriptGenerator::new();
        let next = sample_track("Sunrise", "Nemzzz");

        let open = script_gen.build_chapter_line_with_context(
            &DjChapterKind::EnergySet {
                archetype: DjArchetype::DeepFlow,
            },
            false,
            true,
            DjVoiceId::Ben,
            None,
            Some(&next),
            22,
        );
        assert!(open.back_announce.is_some());
        assert!(open.subtitle.contains("Nemzzz"));
        assert!(!open.speech_text.contains(" — "));

        let prompt_line = script_gen.build_chapter_line_with_context(
            &DjChapterKind::CustomPrompt {
                query: "melodic techno for a morning".to_string(),
            },
            true,
            false,
            DjVoiceId::Ben,
            None,
            Some(&next),
            8,
        );
        assert!(prompt_line.back_announce.is_none());
        assert!(
            prompt_line
                .subtitle
                .to_lowercase()
                .contains("melodic techno for a morning")
        );
        assert!(prompt_line.subtitle.contains("Nemzzz"));
    }
}
