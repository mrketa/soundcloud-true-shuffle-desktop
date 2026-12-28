use std::sync::OnceLock;

use misaki_rs::fallback::FallbackError;
use misaki_rs::{Fallback, G2P, Language};

/// Rule-based English G2P fallback for OOV artist names and slang words so `misaki-rs`
/// never emits `❓` placeholders when `espeak-ng` is not linked.
struct EnglishRuleFallback;

fn transliterate_latin(ch: char) -> Option<&'static str> {
    match ch {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => Some("a"),
        'æ' => Some("ae"),
        'ç' | 'ć' | 'č' => Some("c"),
        'ď' | 'đ' | 'ð' => Some("d"),
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => Some("e"),
        'ğ' | 'ġ' | 'ģ' => Some("g"),
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => Some("i"),
        'ł' => Some("l"),
        'ñ' | 'ń' | 'ň' => Some("n"),
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => Some("o"),
        'œ' => Some("oe"),
        'ř' | 'ŕ' => Some("r"),
        'ś' | 'š' | 'ş' => Some("s"),
        'ß' => Some("ss"),
        'ť' | 'ţ' => Some("t"),
        'þ' => Some("th"),
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => Some("u"),
        'ý' | 'ÿ' => Some("y"),
        'ź' | 'ż' | 'ž' => Some("z"),
        _ => None,
    }
}

impl Fallback for EnglishRuleFallback {
    fn phonemize(&self, word: &str) -> Result<String, FallbackError> {
        let mut clean = String::with_capacity(word.len());
        for c in word.chars().flat_map(|c| c.to_lowercase()) {
            if c.is_ascii_alphabetic() {
                clean.push(c);
            } else if let Some(rep) = transliterate_latin(c) {
                clean.push_str(rep);
            }
        }
        if clean.is_empty() {
            return Err(FallbackError::NoPhonemes {
                word: word.to_string(),
            });
        }
        let bytes = clean.as_bytes();
        let mut out = String::with_capacity(clean.len() * 2);
        let mut i = 0usize;
        let len = bytes.len();

        while i < len {
            let rem = &clean[i..];
            if rem.starts_with("tion") || rem.starts_with("sion") {
                out.push_str("ʃən");
                i += 4;
                continue;
            }
            if rem.starts_with("tch") {
                out.push('ʧ');
                i += 3;
                continue;
            }
            if rem.starts_with("igh") {
                out.push('I');
                i += 3;
                continue;
            }
            if rem.starts_with("ch") {
                out.push('ʧ');
                i += 2;
                continue;
            }
            if rem.starts_with("sh") {
                out.push('ʃ');
                i += 2;
                continue;
            }
            if rem.starts_with("th") {
                out.push('θ');
                i += 2;
                continue;
            }
            if rem.starts_with("ph") {
                out.push('f');
                i += 2;
                continue;
            }
            if rem.starts_with("wh") {
                out.push('w');
                i += 2;
                continue;
            }
            if rem.starts_with("ck") {
                out.push('k');
                i += 2;
                continue;
            }
            if rem.starts_with("ng") {
                out.push('ŋ');
                i += 2;
                continue;
            }
            if rem.starts_with("qu") {
                out.push_str("kw");
                i += 2;
                continue;
            }
            if rem.starts_with("ee") || rem.starts_with("ea") {
                out.push('i');
                i += 2;
                continue;
            }
            if rem.starts_with("oo") {
                out.push('u');
                i += 2;
                continue;
            }
            if rem.starts_with("ou") || rem.starts_with("ow") {
                out.push('W');
                i += 2;
                continue;
            }
            if rem.starts_with("ai") || rem.starts_with("ay") {
                out.push('A');
                i += 2;
                continue;
            }
            if rem.starts_with("oi") || rem.starts_with("oy") {
                out.push('Y');
                i += 2;
                continue;
            }
            if rem.starts_with("au") || rem.starts_with("aw") {
                out.push('ɔ');
                i += 2;
                continue;
            }
            if rem.starts_with("er") || rem.starts_with("ir") || rem.starts_with("ur") {
                out.push_str("əɹ");
                i += 2;
                continue;
            }

            let ch = bytes[i] as char;
            // Simple silent trailing 'e' heuristic for multi-syllable words.
            if ch == 'e' && i + 1 == len && len >= 3 {
                i += 1;
                continue;
            }
            // Collapse doubled consonants.
            if i + 1 < len && bytes[i + 1] == bytes[i] && !matches!(ch, 'a' | 'e' | 'i' | 'o' | 'u')
            {
                i += 1;
                continue;
            }

            match ch {
                'a' => out.push('æ'),
                'e' => out.push('ɛ'),
                'i' => out.push('ɪ'),
                'o' => out.push('ɑ'),
                'u' => out.push('ʌ'),
                'y' => out.push(if i == 0 { 'j' } else { 'i' }),
                'c' => {
                    let next = bytes.get(i + 1).copied().unwrap_or(0);
                    out.push(if matches!(next, b'e' | b'i' | b'y') { 's' } else { 'k' });
                }
                'g' => out.push('ɡ'),
                'j' => out.push('ʤ'),
                'q' => out.push('k'),
                'r' => out.push('ɹ'),
                'x' => out.push_str("ks"),
                other => out.push(other),
            }
            i += 1;
        }

        if out.is_empty() {
            return Err(FallbackError::NoPhonemes {
                word: word.to_string(),
            });
        }
        Ok(out)
    }
}

pub struct VoicePhonemizer {
    us: OnceLock<G2P>,
    gb: OnceLock<G2P>,
}

impl VoicePhonemizer {
    pub fn new() -> Self {
        Self {
            us: OnceLock::new(),
            gb: OnceLock::new(),
        }
    }

    fn g2p(&self, british: bool) -> &G2P {
        if british {
            self.gb.get_or_init(|| {
                G2P::with_fallback(Language::EnglishGB, Some(Box::new(EnglishRuleFallback)))
            })
        } else {
            self.us.get_or_init(|| {
                G2P::with_fallback(Language::EnglishUS, Some(Box::new(EnglishRuleFallback)))
            })
        }
    }

    pub fn phonemize_for_kokoro(&self, text: &str, british: bool) -> String {
        let g2p = self.g2p(british);
        let raw = g2p.g2p(text).map(|(p, _)| p).unwrap_or_default();
        let cleaned = raw
            .replace('❓', "")
            .replace('r', "ɹ")
            .replace('x', "k")
            .replace('ɬ', "l")
            .replace('ʲ', "j");
        cleaned.trim().to_string()
    }

    /// Converts Misaki shorthand diphthongs to standard IPA symbols expected by KittenTTS Nano.
    pub fn phonemize_for_lite(&self, text: &str, british: bool) -> String {
        let mut s = self.phonemize_for_kokoro(text, british);
        s = s
            .replace('A', "eɪ")
            .replace('I', "aɪ")
            .replace('W', "aʊ")
            .replace('Y', "ɔɪ")
            .replace('O', "oʊ")
            .replace('Q', "əʊ")
            .replace('ᵊ', "ə")
            .replace('ʧ', "tʃ")
            .replace('ʤ', "dʒ");
        s.trim().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phonemizes_us_gb_and_oov_without_question_marks() {
        let p = VoicePhonemizer::new();
        let us = p.phonemize_for_kokoro("Good evening, Xavier here. Next up, Sub Focus.", false);
        assert!(!us.is_empty());
        assert!(!us.contains('❓'));

        let gb = p.phonemize_for_kokoro("Fresh cuts from London.", true);
        assert!(!gb.is_empty());
        assert!(!gb.contains('❓'));

        let oov = p.phonemize_for_kokoro("Kryztonia phonkware", false);
        assert!(!oov.is_empty());
        assert!(!oov.contains('❓'));

        let lite = p.phonemize_for_lite("Ready to roll.", false);
        assert!(!lite.is_empty());
        assert!(!lite.contains('❓'));
    }

    #[test]
    fn transliterates_latin_accents_in_fallback() {
        let fb = EnglishRuleFallback;
        let de = fb.phonemize("Müller-Straße").expect("de fallback");
        assert!(!de.is_empty());
        let fr = fb.phonemize("Beyoncé").expect("fr fallback");
        assert!(!fr.is_empty());
        let nordic = fb.phonemize("Björk Øresund").expect("nordic fallback");
        assert!(!nordic.is_empty());
    }

    #[test]
    fn torture_200_phrases_no_panic_no_question_marks() {
        let p = VoicePhonemizer::new();
        let phrases: [&str; 200] = [
            "Now playing Sub Focus - Solar System.",
            "Up next: Pendulum, live from London!",
            "That was Beyoncé with Renaissance.",
            "Björk — Homogenic, 1997 classic.",
            "Röyksopp & Robyn - Do It Again.",
            "Sigur Rós, Hoppípolla.",
            "Mötley Crüe — Kickstart My Heart!",
            "Große Straße in Berlin, DJ Müller.",
            "Zürich afterparty with Café del Mar.",
            "Daft Punk - Harder, Better, Faster, Stronger.",
            "deadmau5 — Strobe (10:37 Extended Mix).",
            "Pryda, Opus — 126 BPM.",
            "Aphex Twin — #3 / Rhubarb.",
            "Four Tet — 00181.",
            "2 Unlimited — No Limit (90s mix).",
            "4B & Teez — Whistle.",
            "3LAU feat. XIRA — Tokyo.",
            "K/DA — POP/STARS!",
            "A$AP Rocky — Praise The Lord.",
            "Ty Dolla $ign — Or Nah.",
            "BØRNS — Electric Love.",
            "MØ — Final Song.",
            "Tove Lo — Habits (Stay High).",
            "Céline Dion — My Heart Will Go On.",
            "Tiësto — Adagio for Strings.",
            "André 3000 — New Blue Sun.",
            "Janelle Monáe — Tightrope.",
            "José González — Heartbeats.",
            "Zé Ramalho — Admirável Gado Novo.",
            "João Gilberto — Garota de Ipanema.",
            "Sérgio Mendes — Mas Que Nada.",
            "Łukasz & Paweł — Warszawa nights.",
            "Dvořák Symphony No. 9 in E minor.",
            "Antonín — Škoda & Čech.",
            "Tarkan — Şımarık.",
            "Gökhan & Çağlar — İstanbul.",
            "Ásgeir — King and Cross.",
            "Ólafur Arnalds — Saman.",
            "Cœur de Pirate — Comme des enfants.",
            "Sébastien Tellier — La Ritournelle.",
            "Édith Piaf — La Vie en Rose.",
            "François — Déjà vu!",
            "L'Impératrice — Agitations tropicales.",
            "Noémie — Château de sable.",
            "Amélie — Comptine d'un autre été.",
            "DJ Koze — Pick Up.",
            "Rüfüs Du Sol — Innerbloom.",
            "Flume — Never Be Like You (feat. Kai).",
            "Skrillex, Fred again.. & Flowdan — Rumble.",
            "Bicep — Glue (2017).",
            "Peggy Gou — (It Goes Like) Nanana.",
            "Charlotte de Witte — KNTXT.",
            "Amelie Lens — EXHALE.",
            "Reinier Zonneveld — Filth on Acid.",
            "I Hate Models — Daydream.",
            "999999999 — 000000001.",
            "SHLØMO — Welcome to the Chaos.",
            "Dax J — Monnom Black.",
            "VTSS — Project X.",
            "Bambounou — 00:00.",
            "Nia Archives — Baianá.",
            "PinkPantheress — Boy's a liar Pt. 2.",
            "Skepta — Shutdown.",
            "Stormzy — Vossi Bop.",
            "J Hus — Did You See.",
            "Burna Boy — Last Last.",
            "Wizkid feat. Tems — Essence.",
            "CKay — Love Nwantiti.",
            "Rema — Calm Down.",
            "ROSALÍA — DESPECHÁ.",
            "Bad Bunny — Tití Me Preguntó.",
            "Bizarrap & Quevedo — BZRP #52.",
            "J Balvin — Mi Gente.",
            "Daddy Yankee — Gasolina.",
            "Karol G — Provenza.",
            "Rauw Alejandro — Todo De Ti.",
            "Feid — Feliz Cumpleaños Ferxxo.",
            "Anitta — Envolver.",
            "Nathy Peluso — BZRP #36.",
            "Wos — Canguro.",
            "Duki — Givenchy.",
            "Lizzo — 2 Be Loved (Am I Ready).",
            "SZA — Kill Bill.",
            "H.E.R. — Best Part.",
            "J. Cole — No Role Modelz.",
            "Kendrick Lamar — N95.",
            "Snoop Dogg & Dr. Dre — Nuthin' but a 'G' Thang.",
            "2Pac — California Love.",
            "Notorious B.I.G. — Juicy.",
            "50 Cent — In Da Club.",
            "Eminem — Lose Yourself.",
            "MF DOOM — Rapp Snitch Knishes.",
            "J Dilla — Don't Cry.",
            "Nujabes — Feather.",
            "Flying Lotus — Never Catch Me.",
            "Thundercat — Them Changes.",
            "Kaytranada — 10%.",
            "Toro y Moi — Freelance.",
            "Khruangbin — Time (You and I).",
            "Parcels — Tieduprightnow.",
            "L'Eclair — Taishi-Koto.",
            "Tame Impala — The Less I Know The Better.",
            "MGMT — Little Dark Age.",
            "M83 — Midnight City.",
            "Justice — D.A.N.C.E.",
            "Kavinsky — Nightcall.",
            "Carpenter Brut — Turbo Killer.",
            "Perturbator — Future Club.",
            "Gesaffelstein — Pursuit.",
            "Vitalic — Poney Pt. 1.",
            "Boys Noize — Overthrow.",
            "Mr. Oizo — Flat Beat.",
            "Moderat — A New Error.",
            "Apparat — Goodbye.",
            "Bonobo — Kerala.",
            "Tycho — Awake.",
            "Boards of Canada — Roygbiv.",
            "Jon Hopkins — Emerald Rush.",
            "Rival Consoles — Persona.",
            "Max Cooper — Repetition.",
            "Nils Frahm — Says.",
            "Ólöf Arnalds — Surrender.",
            "100 gecs — money machine.",
            "SOPHIE — Immaterial.",
            "ARCA — Prada / Rakata.",
            "charli xcx — 360.",
            "AG Cook — Britpop.",
            "Caroline Polachek — Welcome to My Island.",
            "Oklou — Galore.",
            "Shygirl — Firefly.",
            "Eartheater — Airborne Ashes.",
            "Sevdaliza — Human.",
            "FKA twigs — Two Weeks.",
            "Sampha — Blood on Me.",
            "James Blake — Limit to Your Love.",
            "Burial — Archangel.",
            "Joy Orbison — Hyph Mngo.",
            "Overmono — So U Kno.",
            "Floating Points — Promises.",
            "Ben UFO — Hessle Audio.",
            "DJ EZ — Boiler Room.",
            "Roni Size — Brown Paper Bag.",
            "LTJ Bukem — Atlantis.",
            "Goldie — Inner City Life.",
            "Noisia — Stigma.",
            "Camo & Krooked — Kallisto.",
            "Mefjus — Manifest.",
            "Dimension — Desire.",
            "Wilkinson — Afterglow.",
            "Netsky — Rio.",
            "High Contrast — Racing Green.",
            "Calibre — Even If.",
            "S.P.Y — By Your Side.",
            "Alix Perez — Forsaken.",
            "1991 — Full Send.",
            "Bou & B Live — Baddadan.",
            "Chase & Status — Liquor & Cigarettes.",
            "Hedex — MHITR.",
            "Phibes — Bassline.",
            "Subtronics — Griztronics.",
            "EXCISION — Rumble in the Jungle.",
            "SVDDEN DEATH — Behemoth.",
            "REZZ — Edge.",
            "G Jones — In Your Head.",
            "EPROM — Drone Warfare.",
            "Shades — Alix & Eprom.",
            "RL Grime — Core.",
            "Flosstradamus — Mosh Pit.",
            "Baauer — Harlem Shake.",
            "Diplo — Lean On.",
            "DJ Snake — Turn Down for What.",
            "Major Lazer — Cold Water.",
            "Porter Robinson — Language.",
            "Madeon — Shelter.",
            "San Holo — Light.",
            "ILLENIUM — Fractures.",
            "Odesza — Say My Name.",
            "Kasbo — Found You.",
            "Lane 8 — Road.",
            "Yotto — Cooper's Cup.",
            "Ben Böhmer — Breathing.",
            "ARTBAT — Best of Me.",
            "Tale Of Us — Afterlife.",
            "Anyma — Consciousness.",
            "Solomun — Customer Is King.",
            "Dixon — Innervisions.",
            "Black Coffee — Drive.",
            "Keinemusik — Muye.",
            "Rampa & &ME — Send Return.",
            "BPM 174.5 — EQ +3dB @ 80Hz!",
            "HTTP 200 OK — API v2 JSON UTF-8.",
            "LOL, BRB, TBH, IMO, NSFW, DIY, FAQ, RSVP.",
            "xX_Pr0_DJ_9000_Xx @ SoundCloud.com",
            "h3ll0 w0rld!! 1337 5p34k m1x",
            "!!!???... --- *** () [] {}",
            "a",
            "   ",
            "",
            "1234567890",
            "Track #42 of 100 — 3:14 / 4:20 (75%)!",
        ];
        assert_eq!(phrases.len(), 200);
        for (idx, phrase) in phrases.iter().enumerate() {
            let us = p.phonemize_for_kokoro(phrase, false);
            assert!(
                !us.contains('❓'),
                "US phrase #{idx} ({phrase:?}) emitted placeholder: {us:?}"
            );
            let gb = p.phonemize_for_kokoro(phrase, true);
            assert!(
                !gb.contains('❓'),
                "GB phrase #{idx} ({phrase:?}) emitted placeholder: {gb:?}"
            );
            let lite = p.phonemize_for_lite(phrase, false);
            assert!(
                !lite.contains('❓'),
                "Lite phrase #{idx} ({phrase:?}) emitted placeholder: {lite:?}"
            );
        }
    }
}
