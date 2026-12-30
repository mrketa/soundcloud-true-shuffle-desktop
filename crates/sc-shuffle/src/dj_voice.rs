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

        let templates: Vec<ScriptTemplate> = if voice == DjVoiceId::Ben {
            let (ben_greeting, ben_greeting_lc) = match daypart {
                DjDaypart::Morning => ("Good morning", "good morning"),
                DjDaypart::Afternoon => ("Good afternoon", "good afternoon"),
                DjDaypart::Evening => ("Good evening", "good evening"),
                DjDaypart::Night => ("What's good", "what's good"),
            };
            match reason {
                DjAnnounceReason::VoicePreview => vec![
                    ScriptTemplate {
                        key: "ben-preview-1",
                        speech: "Hey, what's good! Ben here — studio mic's live and ready to keep your queue flowing.".to_string(),
                        subtitle: "Ben is ready on deck.".to_string(),
                    },
                    ScriptTemplate {
                        key: "ben-preview-2",
                        speech: "Hey, Ben here! Soundcheck's crisp and warm — let's spin something good.".to_string(),
                        subtitle: "Ben · live voice preview.".to_string(),
                    },
                    ScriptTemplate {
                        key: "ben-preview-3",
                        speech: "What's up, Ben here! Ready to keep your transitions tight and the vibe right.".to_string(),
                        subtitle: "Ben soundcheck complete.".to_string(),
                    },
                    ScriptTemplate {
                        key: "ben-preview-4",
                        speech: "Ben on the mic! Levels are dialed in and I'm ready whenever you want to roll.".to_string(),
                        subtitle: "Ben · studio check passed.".to_string(),
                    },
                    ScriptTemplate {
                        key: "ben-preview-5",
                        speech: "Testing one, two — Ben here. Everything's sounding clean on my end, let's get a session going.".to_string(),
                        subtitle: "Ben is standing by.".to_string(),
                    },
                ],
                DjAnnounceReason::ColdOpen => {
                    if track.is_some() {
                        vec![
                            ScriptTemplate {
                                key: "ben-open-1",
                                speech: format!("Hey, {ben_greeting_lc}! Ben here — got a killer run lined up for you, kicking things off with {pair_comma}."),
                                subtitle: format!("Ben opening with {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-open-2",
                                speech: format!("{ben_greeting}, Ben here! Let's jump right into your set with {pair_with}."),
                                subtitle: format!("Opening set · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-open-3",
                                speech: format!("Hey, it's Ben! Glad you're here — firing up the session with {pair_on}."),
                                subtitle: format!("Session live · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-open-4",
                                speech: format!("{ben_greeting}, Ben here! Locking straight into {lane}, starting off strong with {pair_comma}."),
                                subtitle: format!("Opening {lane} · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-open-5",
                                speech: format!("Welcome back — Ben in the booth. First track on the board is {pair_with}."),
                                subtitle: format!("First up · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-open-6",
                                speech: format!("{ben_greeting}! Ben here, pulling together a fresh mix for you starting with {pair_comma}."),
                                subtitle: format!("Starting mix · {artist_vis} — \"{title_vis}\"."),
                            },
                        ]
                    } else {
                        vec![ScriptTemplate {
                            key: "ben-open-empty",
                            speech: format!("{ben_greeting}, Ben here! True DJ is live — hit play and let's get it moving."),
                            subtitle: "Ben is ready. Hit play to start.".to_string(),
                        }]
                    }
                }
                DjAnnounceReason::SkipRecalibrate => vec![
                    ScriptTemplate {
                        key: "ben-recal-1",
                        speech: format!("Alright, I hear you — switching it up! Flipping the vibe right over to {pair_comma}."),
                        subtitle: format!("Pivoting the vibe · {artist_vis} — \"{title_vis}\"."),
                    },
                    ScriptTemplate {
                        key: "ben-recal-2",
                        speech: format!("Got you, let's change lanes! I've got something that hits way harder — here's {pair_with}."),
                        subtitle: format!("Recalibrating your set · {artist_vis} — \"{title_vis}\"."),
                    },
                    ScriptTemplate {
                        key: "ben-recal-3",
                        speech: format!("Fair enough, let's flip the energy! Coming in fresh with {lead_target}."),
                        subtitle: format!("Switching gears · starting with {artist_vis}."),
                    },
                    ScriptTemplate {
                        key: "ben-recal-4",
                        speech: format!("Say less, moving past that one. Let's try {pair_comma} instead."),
                        subtitle: format!("Skipping lane · {artist_vis} — \"{title_vis}\"."),
                    },
                    ScriptTemplate {
                        key: "ben-recal-5",
                        speech: format!("Not the moment for that track — I got a better angle right here with {pair_on}."),
                        subtitle: format!("Adjusting flow · {artist_vis} — \"{title_vis}\"."),
                    },
                    ScriptTemplate {
                        key: "ben-recal-6",
                        speech: format!("Got the message. Let's reset the tempo and roll into {pair_with}."),
                        subtitle: format!("Tempo reset · {artist_vis} — \"{title_vis}\"."),
                    },
                ],
                DjAnnounceReason::VibeSwitch => vec![
                    ScriptTemplate {
                        key: "ben-switch-1",
                        speech: format!("Alright, time to switch up the mood! Jumping into {lane}, kicking off with {pair_on}."),
                        subtitle: format!("Switching up the vibe · {lane}."),
                    },
                    ScriptTemplate {
                        key: "ben-switch-2",
                        speech: format!("Let's shift gears right here! Moving into {lane}, led by {lead_target}."),
                        subtitle: format!("New chapter · {lane} led by {artist_vis}."),
                    },
                    ScriptTemplate {
                        key: "ben-switch-3",
                        speech: format!("Taking the room somewhere fresh right now — here's {pair_with} to set it off."),
                        subtitle: format!("Fresh direction · {artist_vis} — \"{title_vis}\"."),
                    },
                    ScriptTemplate {
                        key: "ben-switch-4",
                        speech: format!("Changing the scenery a bit. Setting up {lane} starting with {pair_comma}."),
                        subtitle: format!("New mood · {lane}."),
                    },
                    ScriptTemplate {
                        key: "ben-switch-5",
                        speech: format!("Time for a new chapter in this mix — dialing into {lane} with {pair_with}."),
                        subtitle: format!("Shifting into {lane} · {artist_vis}."),
                    },
                    ScriptTemplate {
                        key: "ben-switch-6",
                        speech: format!("Let's turn a corner right here. Up next for {lane}, {pair_on}."),
                        subtitle: format!("Pivoting to {lane} · {artist_vis}."),
                    },
                ],
                DjAnnounceReason::DiscoveryExpand => vec![
                    ScriptTemplate {
                        key: "ben-disc-1",
                        speech: format!("I went crate-digging on SoundCloud and dropped a few fresh cuts into your queue! Up next, {pair_comma}."),
                        subtitle: format!("Discovery expanded · {artist_vis} — \"{title_vis}\"."),
                    },
                    ScriptTemplate {
                        key: "ben-disc-2",
                        speech: format!("Pulled a couple of hidden gems that fit your vibe right now — keep an ear out for {pair_on}."),
                        subtitle: "Related tracks added to your queue.".to_string(),
                    },
                    ScriptTemplate {
                        key: "ben-disc-3",
                        speech: format!("Mixing in something brand new you're gonna love! Up soon, {lead_target}."),
                        subtitle: format!("Fresh cuts lined up · {artist_vis}."),
                    },
                    ScriptTemplate {
                        key: "ben-disc-4",
                        speech: format!("Just tossed a handful of fresh SoundCloud finds into the rotation. First taste is {pair_with}."),
                        subtitle: format!("New finds queued · {artist_vis} — \"{title_vis}\"."),
                    },
                    ScriptTemplate {
                        key: "ben-disc-5",
                        speech: format!("Widening the crate a little with some tracks you might not have heard yet — starting with {pair_comma}."),
                        subtitle: format!("Fresh rotation · {artist_vis}."),
                    },
                    ScriptTemplate {
                        key: "ben-disc-6",
                        speech: format!("Found a few new names matching your taste today. Let's check out {pair_on} next."),
                        subtitle: format!("Discovery added · {artist_vis} — \"{title_vis}\"."),
                    },
                ],
                DjAnnounceReason::SetTransition => {
                    let mut list = match archetype {
                        DjArchetype::Warmup => vec![
                            ScriptTemplate {
                                key: "ben-trans-warm-1",
                                speech: format!("Easing right into the groove! Next up, {pair_comma}."),
                                subtitle: format!("Warmup flow · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-warm-2",
                                speech: format!("Loving this pocket we're in — rolling straight into {pair_with}."),
                                subtitle: format!("Next up · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-warm-3",
                                speech: format!("Keeping the warmup feeling smooth and bright! Here's {pair_on}."),
                                subtitle: format!("Warmup pocket · {artist_vis}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-warm-4",
                                speech: format!("Nice and unhurried on this next handoff — {pair_comma}."),
                                subtitle: format!("Easy groove · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-warm-5",
                                speech: format!("Warming the speakers up slowly with {pair_with}."),
                                subtitle: format!("Warmup selection · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-warm-6",
                                speech: format!("Taking our time getting there. Coming up right now, {lead_target}."),
                                subtitle: format!("Steady warmup · {artist_vis}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-warm-7",
                                speech: format!("Soft glide into the next tempo with {pair_on}."),
                                subtitle: format!("Smooth glide · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-warm-8",
                                speech: format!("Letting this session breathe a bit — here's {pair_comma}."),
                                subtitle: format!("Open warmup · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-warm-9",
                                speech: format!("Good energy without rushing anything. Next track is {pair_with}."),
                                subtitle: format!("Warmup mix · {artist_vis}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-warm-10",
                                speech: format!("Slipping another easygoing cut into the mix — {pair_on}."),
                                subtitle: format!("Chill transition · {artist_vis} — \"{title_vis}\"."),
                            },
                        ],
                        DjArchetype::PeakEnergy => vec![
                            ScriptTemplate {
                                key: "ben-trans-peak-1",
                                speech: format!("Alright, turning it all the way up! Here's {pair_with}."),
                                subtitle: format!("Peak energy · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-peak-2",
                                speech: format!("Energy's electric right now — keeping it moving with {lead_target}."),
                                subtitle: format!("Up-tempo momentum · {artist_vis}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-peak-3",
                                speech: format!("Shifting into high gear! Coming in hot with {pair_on}."),
                                subtitle: format!("Peak push · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-peak-4",
                                speech: format!("No letting up here. Dropping {pair_comma} into the mix."),
                                subtitle: format!("High gear · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-peak-5",
                                speech: format!("Right on cue for the loud part of the set — {pair_with}."),
                                subtitle: format!("Peak run · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-peak-6",
                                speech: format!("Keeping the pulse fast and tight with {pair_on}."),
                                subtitle: format!("Fast pulse · {artist_vis}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-peak-7",
                                speech: format!("Big transition coming up — let {lead_target} carry this one."),
                                subtitle: format!("Momentum builder · {artist_vis}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-peak-8",
                                speech: format!("We're rolling full speed now. Next up, {pair_comma}."),
                                subtitle: format!("Full speed · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-peak-9",
                                speech: format!("Cranking the tension up another notch with {pair_with}."),
                                subtitle: format!("Rising energy · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-peak-10",
                                speech: format!("Straight into the next banger — {pair_on}."),
                                subtitle: format!("Peak pick · {artist_vis} — \"{title_vis}\"."),
                            },
                        ],
                        DjArchetype::DeepFlow => vec![
                            ScriptTemplate {
                                key: "ben-trans-deep-1",
                                speech: format!("Keeping the momentum right in the pocket — next up, {pair_comma}."),
                                subtitle: format!("Deep flow · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-deep-2",
                                speech: format!("Keeping that groove locked tight! Up next, {pair_with}."),
                                subtitle: format!("Next up · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-deep-3",
                                speech: format!("Clean handoff right here — sliding straight into {lead_target}."),
                                subtitle: format!("Locked groove · {artist_vis}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-deep-4",
                                speech: format!("We're cruising nicely now. Let's bring in {pair_on}."),
                                subtitle: format!("Steady cruise · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-deep-5",
                                speech: format!("Don't break the rhythm — passing the baton to {pair_with}."),
                                subtitle: format!("Seamless handoff · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-deep-6",
                                speech: format!("Heads down, locked into the beat. Here comes {pair_comma}."),
                                subtitle: format!("In the zone · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-deep-7",
                                speech: format!("Blending right into the next layer with {pair_on}."),
                                subtitle: format!("Layered flow · {artist_vis}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-deep-8",
                                speech: format!("Holding that steady groove right here — {lead_target}."),
                                subtitle: format!("Deep groove · {artist_vis}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-deep-9",
                                speech: format!("Just letting the sequence flow naturally into {pair_with}."),
                                subtitle: format!("Natural flow · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-deep-10",
                                speech: format!("Another smooth turn in the road — {pair_comma} taking over."),
                                subtitle: format!("Deep rotation · {artist_vis} — \"{title_vis}\"."),
                            },
                        ],
                        DjArchetype::Discovery => vec![
                            ScriptTemplate {
                                key: "ben-trans-disc-1",
                                speech: format!("Got something fresh lined up to keep the mix moving! Check out {pair_on}."),
                                subtitle: format!("Discovery run · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-disc-2",
                                speech: format!("Switching it up with a fresh pick right here — {pair_comma}."),
                                subtitle: format!("Fresh pick · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-disc-3",
                                speech: format!("Dropping a brand new cut into the set for you. Here's {pair_with}."),
                                subtitle: format!("Next discovery · {artist_vis}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-disc-4",
                                speech: format!("Trying out a left-field pick next — {pair_comma}."),
                                subtitle: format!("Fresh angle · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-disc-5",
                                speech: format!("Stepping slightly off the beaten path with {pair_on}."),
                                subtitle: format!("Off the path · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-disc-6",
                                speech: format!("Always fun sneaking a wildcard into the queue — {lead_target}."),
                                subtitle: format!("Wildcard pick · {artist_vis}."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-disc-7",
                                speech: format!("Here's a fresh angle you might like next: {pair_with}."),
                                subtitle: format!("New discovery · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-disc-8",
                                speech: format!("Keeping things unpredictable with {pair_comma}."),
                                subtitle: format!("Fresh turn · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-disc-9",
                                speech: format!("Curious how this one hits for you — {pair_on}."),
                                subtitle: format!("Discovery pick · {artist_vis} — \"{title_vis}\"."),
                            },
                            ScriptTemplate {
                                key: "ben-trans-disc-10",
                                speech: format!("New sound sliding into the deck right now with {pair_with}."),
                                subtitle: format!("Fresh cut · {artist_vis} — \"{title_vis}\"."),
                            },
                        ],
                    };
                    list.extend([
                        ScriptTemplate {
                            key: "ben-trans-any-1",
                            speech: format!("Alright, lining up {pair_comma} for you next."),
                            subtitle: format!("Up next · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ben-trans-any-2",
                            speech: format!("Here's another solid one for the queue — {pair_with}."),
                            subtitle: format!("Queue pick · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ben-trans-any-3",
                            speech: format!("Let's keep the music moving with {pair_on}."),
                            subtitle: format!("Now rolling · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ben-trans-any-4",
                            speech: format!("Next up on deck, {pair_comma}."),
                            subtitle: format!("On deck · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ben-trans-any-5",
                            speech: format!("Got {pair_with} queued up right here."),
                            subtitle: format!("Queued up · {artist_vis} — \"{title_vis}\"."),
                        },
                    ]);
                    if let Some(t) = track {
                        if let Some(genre) = clean_genre_for_dj_speech(t) {
                            list.push(ScriptTemplate {
                                key: "ben-ctx-genre-1",
                                speech: format!("Keeping that {genre} vibe alive — here's {pair_comma}."),
                                subtitle: format!("{genre} · {artist_vis} — \"{title_vis}\"."),
                            });
                            list.push(ScriptTemplate {
                                key: "ben-ctx-genre-2",
                                speech: format!("Staying in a {genre} pocket right now with {pair_with}."),
                                subtitle: format!("{genre} flow · {artist_vis} — \"{title_vis}\"."),
                            });
                        }
                        if let Some(year) = extract_release_year_for_dj(t) {
                            list.push(ScriptTemplate {
                                key: "ben-ctx-year-1",
                                speech: format!("Pulling one out from {year} for this next spot — {pair_comma}."),
                                subtitle: format!("From {year} · {artist_vis} — \"{title_vis}\"."),
                            });
                        }
                        if is_underground_gem(t) {
                            list.push(ScriptTemplate {
                                key: "ben-ctx-gem-1",
                                speech: format!("Love digging up an underground cut like this — here's {pair_with}."),
                                subtitle: format!("Underground gem · {artist_vis} — \"{title_vis}\"."),
                            });
                        }
                        if is_long_journey(t) {
                            list.push(ScriptTemplate {
                                key: "ben-ctx-long-1",
                                speech: format!("Settling into a longer ride on this next one — {pair_comma}."),
                                subtitle: format!("Extended cut · {artist_vis} — \"{title_vis}\"."),
                            });
                        }
                    }
                    if daypart == DjDaypart::Night {
                        list.push(ScriptTemplate {
                            key: "ben-ctx-night-1",
                            speech: format!("Late-night rotation hitting just right — up next, {pair_comma}."),
                            subtitle: format!("Late-night · {artist_vis} — \"{title_vis}\"."),
                        });
                    } else if daypart == DjDaypart::Morning {
                        list.push(ScriptTemplate {
                            key: "ben-ctx-morning-1",
                            speech: format!("Solid pick for the morning session — here's {pair_with}."),
                            subtitle: format!("Morning session · {artist_vis} — \"{title_vis}\"."),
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
            DjAnnounceReason::SetTransition => {
                let mut list = match archetype {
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
                        ScriptTemplate {
                            key: "trans-warm-4",
                            speech: format!("Easy transition into the next track — {pair_comma}."),
                            subtitle: format!("Warmup selection · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "trans-warm-5",
                            speech: format!("Keeping the mood mellow and moving with {pair_with}."),
                            subtitle: format!("Steady warmup · {artist_vis}."),
                        },
                        ScriptTemplate {
                            key: "trans-warm-6",
                            speech: format!("Opening things up gently right here with {pair_on}."),
                            subtitle: format!("Gentle groove · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "trans-warm-7",
                            speech: format!("Next up in the warmup run, {lead_target}."),
                            subtitle: format!("Warmup next · {artist_vis}."),
                        },
                        ScriptTemplate {
                            key: "trans-warm-8",
                            speech: format!("Rolling smoothly into {pair_comma}."),
                            subtitle: format!("Smooth warmup · {artist_vis} — \"{title_vis}\"."),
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
                        ScriptTemplate {
                            key: "trans-peak-4",
                            speech: format!("Stepping the pace up with {pair_comma}."),
                            subtitle: format!("High energy · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "trans-peak-5",
                            speech: format!("No slowing down here — bringing in {pair_with}."),
                            subtitle: format!("Peak run · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "trans-peak-6",
                            speech: format!("Riding that high right into {pair_on}."),
                            subtitle: format!("Up-tempo · {artist_vis}."),
                        },
                        ScriptTemplate {
                            key: "trans-peak-7",
                            speech: format!("Keeping the energy driving with {pair_comma}."),
                            subtitle: format!("Driving set · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "trans-peak-8",
                            speech: format!("Full momentum straight into {lead_target}."),
                            subtitle: format!("Peak momentum · {artist_vis}."),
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
                        ScriptTemplate {
                            key: "trans-deep-4",
                            speech: format!("Staying in the zone with {pair_on}."),
                            subtitle: format!("In the zone · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "trans-deep-5",
                            speech: format!("Letting the rhythm carry straight into {pair_comma}."),
                            subtitle: format!("Steady flow · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "trans-deep-6",
                            speech: format!("Seamless turn right here — {pair_with}."),
                            subtitle: format!("Seamless mix · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "trans-deep-7",
                            speech: format!("Keeping the pulse unbroken with {pair_on}."),
                            subtitle: format!("Deep pulse · {artist_vis}."),
                        },
                        ScriptTemplate {
                            key: "trans-deep-8",
                            speech: format!("Drifting smoothly over to {pair_comma}."),
                            subtitle: format!("Deep rotation · {artist_vis} — \"{title_vis}\"."),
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
                        ScriptTemplate {
                            key: "trans-disc-4",
                            speech: format!("Adding a new flavor to the queue — {pair_comma}."),
                            subtitle: format!("New flavor · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "trans-disc-5",
                            speech: format!("Exploring another corner of the mix with {pair_on}."),
                            subtitle: format!("Exploring · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "trans-disc-6",
                            speech: format!("Here's a fresh angle coming up next — {lead_target}."),
                            subtitle: format!("Fresh angle · {artist_vis}."),
                        },
                        ScriptTemplate {
                            key: "trans-disc-7",
                            speech: format!("Keeping the selection surprising with {pair_with}."),
                            subtitle: format!("Surprise pick · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "trans-disc-8",
                            speech: format!("Switching things up right here with {pair_comma}."),
                            subtitle: format!("Fresh turn · {artist_vis} — \"{title_vis}\"."),
                        },
                    ],
                };
                if let Some(t) = track {
                    if let Some(genre) = clean_genre_for_dj_speech(t) {
                        list.push(ScriptTemplate {
                            key: "std-ctx-genre-1",
                            speech: format!("Keeping that {genre} run going with {pair_comma}."),
                            subtitle: format!("{genre} · {artist_vis} — \"{title_vis}\"."),
                        });
                    }
                    if let Some(year) = extract_release_year_for_dj(t) {
                        list.push(ScriptTemplate {
                            key: "std-ctx-year-1",
                            speech: format!("Reaching back to {year} for this next one — {pair_with}."),
                            subtitle: format!("From {year} · {artist_vis} — \"{title_vis}\"."),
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
        use crate::dj_radio::DjChapterKind;
        let _ = DjDaypart::from_hour(hour_0_to_23);
        let host = voice.host_name();

        let raw_artist = first_track.map(Track::artist_name).unwrap_or("");
        let raw_title = first_track.map(|t| t.title.as_str()).unwrap_or("");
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

        let templates: Vec<ScriptTemplate> = match chapter {
            DjChapterKind::GenreSpotlight { genre } => {
                if is_user_skip {
                    vec![
                        ScriptTemplate {
                            key: "ch-genre-skip-1",
                            speech: format!("Alright, switching lanes! Diving into some {genre} right now — starting off with {pair_comma}."),
                            subtitle: format!("{genre} · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ch-genre-skip-2",
                            speech: format!("Got you, changing the vibe! Let's run a {genre} set starting with {pair_with}."),
                            subtitle: format!("Switched to {genre} · {artist_vis}."),
                        },
                        ScriptTemplate {
                            key: "ch-genre-skip-3",
                            speech: format!("Fresh direction coming up — locking into {genre} with {pair_comma}."),
                            subtitle: format!("{genre} set · {artist_vis} — \"{title_vis}\"."),
                        },
                    ]
                } else {
                    vec![
                        ScriptTemplate {
                            key: "ch-genre-auto-1",
                            speech: format!("Next up in your mix, I put together a {genre} run. Leading off with {pair_comma}."),
                            subtitle: format!("{genre} · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ch-genre-auto-2",
                            speech: format!("Shifting into some {genre} for this next stretch — here's {pair_with}."),
                            subtitle: format!("{genre} run · {artist_vis}."),
                        },
                        ScriptTemplate {
                            key: "ch-genre-auto-3",
                            speech: format!("Keeping things fresh with a {genre} block. Kicking off with {pair_comma}."),
                            subtitle: format!("{genre} · {artist_vis} — \"{title_vis}\"."),
                        },
                    ]
                }
            }
            DjChapterKind::HeavyRotation => {
                if is_user_skip {
                    vec![
                        ScriptTemplate {
                            key: "ch-heavy-skip-1",
                            speech: format!("Got you, changing it up! Bringing back a few tracks you've been running nonstop — starting with {pair_comma}."),
                            subtitle: format!("Heavy Rotation · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ch-heavy-skip-2",
                            speech: format!("Alright, switching the vibe! Let's lean on your top favorites right now with {pair_with}."),
                            subtitle: format!("Heavy Rotation · {artist_vis}."),
                        },
                        ScriptTemplate {
                            key: "ch-heavy-skip-3",
                            speech: format!("Flipping over to the ones that always hit for you — first up, {pair_comma}."),
                            subtitle: format!("Heavy Rotation · {artist_vis} — \"{title_vis}\"."),
                        },
                    ]
                } else {
                    vec![
                        ScriptTemplate {
                            key: "ch-heavy-auto-1",
                            speech: format!("Pulling up a few tracks you've been running nonstop lately — starting with {pair_comma}."),
                            subtitle: format!("Heavy Rotation · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ch-heavy-auto-2",
                            speech: format!("Time for a quick run of your heavy rotation favorites. First up, {pair_with}."),
                            subtitle: format!("Heavy Rotation · {artist_vis}."),
                        },
                        ScriptTemplate {
                            key: "ch-heavy-auto-3",
                            speech: format!("You keep coming back to these for a reason. Leading off with {pair_comma}."),
                            subtitle: format!("Heavy Rotation · {artist_vis} — \"{title_vis}\"."),
                        },
                    ]
                }
            }
            DjChapterKind::Throwbacks => {
                if is_user_skip {
                    vec![
                        ScriptTemplate {
                            key: "ch-throw-skip-1",
                            speech: format!("Alright, switching the vibe! Digging into some cuts you haven't spun in a while — starting with {pair_comma}."),
                            subtitle: format!("Throwbacks · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ch-throw-skip-2",
                            speech: format!("Got you, changing it up! Reaching back into your library for {pair_with}."),
                            subtitle: format!("Throwbacks · {artist_vis}."),
                        },
                        ScriptTemplate {
                            key: "ch-throw-skip-3",
                            speech: format!("Let's dust off a few favorites from the archive — first up, {pair_comma}."),
                            subtitle: format!("Throwbacks · {artist_vis} — \"{title_vis}\"."),
                        },
                    ]
                } else {
                    vec![
                        ScriptTemplate {
                            key: "ch-throw-auto-1",
                            speech: format!("Digging into some cuts from your library you haven't spun in a while. First up, {pair_comma}."),
                            subtitle: format!("Throwbacks · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ch-throw-auto-2",
                            speech: format!("Pulling a few older gems back into the spotlight — starting with {pair_with}."),
                            subtitle: format!("Throwbacks · {artist_vis}."),
                        },
                        ScriptTemplate {
                            key: "ch-throw-auto-3",
                            speech: format!("Time to revisit some tracks waiting in your collection. Here's {pair_comma}."),
                            subtitle: format!("Throwbacks · {artist_vis} — \"{title_vis}\"."),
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
                            speech: format!("Alright, switching the vibe! Locking in on {label} for this next run — kicking off with {pair_comma}."),
                            subtitle: format!("Spotlight: {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ch-art-skip-2",
                            speech: format!("Got you, changing it up! Giving {label} a quick spotlight starting with {pair_with}."),
                            subtitle: format!("Artist Spotlight · {artist_vis}."),
                        },
                        ScriptTemplate {
                            key: "ch-art-skip-3",
                            speech: format!("Pivoting straight into a short run from {label}. Here's {pair_comma}."),
                            subtitle: format!("Spotlight: {artist_vis} — \"{title_vis}\"."),
                        },
                    ]
                } else {
                    vec![
                        ScriptTemplate {
                            key: "ch-art-auto-1",
                            speech: format!("Locking in on {label} for this next run — kicking off with {pair_comma}."),
                            subtitle: format!("Spotlight: {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ch-art-auto-2",
                            speech: format!("Giving {label} a mini-set right here in the mix. First track is {pair_with}."),
                            subtitle: format!("Artist Spotlight · {artist_vis}."),
                        },
                        ScriptTemplate {
                            key: "ch-art-auto-3",
                            speech: format!("Zooming in on {label} for the next few tracks — starting with {pair_comma}."),
                            subtitle: format!("Spotlight: {artist_vis} — \"{title_vis}\"."),
                        },
                    ]
                }
            }
            DjChapterKind::FreshDiscovery { seed_artist, .. } => {
                let seed_clean = seed_artist.as_deref().and_then(clean_artist_for_dj_speech);
                let hook = match seed_clean {
                    Some(a) => format!("matching your {a} picks"),
                    None => "matching your taste".to_string(),
                };
                if is_user_skip {
                    vec![
                        ScriptTemplate {
                            key: "ch-disc-skip-1",
                            speech: format!("Got you, changing it up! Went crate-digging on SoundCloud for fresh tracks {hook} — starting with {pair_comma}."),
                            subtitle: format!("Fresh Discovery · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ch-disc-skip-2",
                            speech: format!("Alright, switching lanes! Found some new cuts {hook}. First up, {pair_with}."),
                            subtitle: format!("Fresh Discovery · {artist_vis}."),
                        },
                        ScriptTemplate {
                            key: "ch-disc-skip-3",
                            speech: format!("Jumping into something brand new outside your library — here's {pair_comma}."),
                            subtitle: format!("Fresh Discovery · {artist_vis} — \"{title_vis}\"."),
                        },
                    ]
                } else {
                    vec![
                        ScriptTemplate {
                            key: "ch-disc-auto-1",
                            speech: format!("Went crate-digging on SoundCloud for some fresh tracks {hook}. First find is {pair_comma}."),
                            subtitle: format!("Fresh Discovery · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ch-disc-auto-2",
                            speech: format!("Mixing in a few new discoveries {hook} — check out {pair_with}."),
                            subtitle: format!("Fresh Discovery · {artist_vis}."),
                        },
                        ScriptTemplate {
                            key: "ch-disc-auto-3",
                            speech: format!("Pulled some fresh SoundCloud cuts you might love. Leading off with {pair_comma}."),
                            subtitle: format!("Fresh Discovery · {artist_vis} — \"{title_vis}\"."),
                        },
                    ]
                }
            }
            DjChapterKind::FromYourFeed => {
                if is_user_skip {
                    vec![
                        ScriptTemplate {
                            key: "ch-feed-skip-1",
                            speech: format!("Alright, switching the vibe! Checking what the artists you follow dropped lately — starting with {pair_comma}."),
                            subtitle: format!("From Feed · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ch-feed-skip-2",
                            speech: format!("Got you, changing it up! Jumping straight into your feed with {pair_with}."),
                            subtitle: format!("From Feed · {artist_vis}."),
                        },
                        ScriptTemplate {
                            key: "ch-feed-skip-3",
                            speech: format!("Flipping over to the latest uploads in your feed — here's {pair_comma}."),
                            subtitle: format!("From Feed · {artist_vis} — \"{title_vis}\"."),
                        },
                    ]
                } else {
                    vec![
                        ScriptTemplate {
                            key: "ch-feed-auto-1",
                            speech: format!("Checking in on what the artists you follow have been dropping lately — starting with {pair_comma}."),
                            subtitle: format!("From Feed · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ch-feed-auto-2",
                            speech: format!("Pulling a few fresh posts straight from your feed. First up, {pair_with}."),
                            subtitle: format!("From Feed · {artist_vis}."),
                        },
                        ScriptTemplate {
                            key: "ch-feed-auto-3",
                            speech: format!("Let's see what's new from your circle on SoundCloud — kicking off with {pair_comma}."),
                            subtitle: format!("From Feed · {artist_vis} — \"{title_vis}\"."),
                        },
                    ]
                }
            }
            DjChapterKind::EnergySet { archetype } => {
                let prefix = if is_user_skip {
                    "Alright, switching the vibe! "
                } else {
                    ""
                };
                match archetype {
                    DjArchetype::Warmup => vec![
                        ScriptTemplate {
                            key: "ch-eng-warm-1",
                            speech: format!("{prefix}{host} here — easing into a smooth warmup run with {pair_comma}."),
                            subtitle: format!("Warmup Set · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ch-eng-warm-2",
                            speech: format!("{prefix}Keeping the groove easy and steady for the next few tracks. First up, {pair_with}."),
                            subtitle: format!("Warmup Set · {artist_vis}."),
                        },
                    ],
                    DjArchetype::PeakEnergy => vec![
                        ScriptTemplate {
                            key: "ch-eng-peak-1",
                            speech: format!("{prefix}Turning the energy up with a fast-paced run — starting with {pair_comma}."),
                            subtitle: format!("Peak Energy · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ch-eng-peak-2",
                            speech: format!("{prefix}{host} here, stepping into high gear with {pair_with}."),
                            subtitle: format!("Peak Energy · {artist_vis}."),
                        },
                    ],
                    DjArchetype::DeepFlow => vec![
                        ScriptTemplate {
                            key: "ch-eng-deep-1",
                            speech: format!("{prefix}Locking into a steady deep flow set — kicking off with {pair_comma}."),
                            subtitle: format!("Deep Flow · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ch-eng-deep-2",
                            speech: format!("{prefix}Keeping things rolling smoothly with {pair_with} leading the set."),
                            subtitle: format!("Deep Flow · {artist_vis}."),
                        },
                    ],
                    DjArchetype::Discovery => vec![
                        ScriptTemplate {
                            key: "ch-eng-disc-1",
                            speech: format!("{prefix}Mixing up the rotation with a varied set — starting with {pair_comma}."),
                            subtitle: format!("Mix Switch · {artist_vis} — \"{title_vis}\"."),
                        },
                        ScriptTemplate {
                            key: "ch-eng-disc-2",
                            speech: format!("{prefix}{host} pulling a wildcard chapter together, opening with {pair_with}."),
                            subtitle: format!("Mix Switch · {artist_vis}."),
                        },
                    ],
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
}
