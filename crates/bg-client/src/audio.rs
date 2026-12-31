//! Thin macroquad audio layer. Missing SFX use synthesized placeholder WAVs; missing
//! music is silent.

use crate::manifest::{Manifest, SFX_SLOTS};
use crate::placeholder::{sfx_samples, wav_bytes};
use crate::sfx::MusicCue;
use macroquad::audio::{
    PlaySoundParams, Sound, load_sound_from_bytes, play_sound, set_sound_volume, stop_sound,
};
use std::collections::HashMap;
use std::path::Path;

pub struct Audio {
    sfx: HashMap<&'static str, Sound>,
    music: HashMap<String, Vec<Sound>>,
    current: Option<(MusicCue, Sound)>,
    sfx_gain: f32,
    music_gain: f32,
    pick: usize,
}

/// Read a sound file, trying the `.wav` sibling of a missing `.ogg`.
fn read_sound(root: &Path, rel: &str) -> Option<Vec<u8>> {
    let p = root.join(rel);
    if let Ok(b) = std::fs::read(&p) {
        return Some(b);
    }
    std::fs::read(p.with_extension("wav")).ok()
}

impl Audio {
    pub async fn load(m: &Manifest, root: &Path) -> Audio {
        let mut sfx = HashMap::new();
        for slot in SFX_SLOTS {
            let file = m.sounds.get(slot).and_then(|rel| read_sound(root, rel));
            let mut sound = None;
            if let Some(bytes) = file {
                match load_sound_from_bytes(&bytes).await {
                    Ok(s) => sound = Some(s),
                    Err(e) => log::warn!("sound {slot}: {e}; using placeholder"),
                }
            }
            if sound.is_none() {
                sound = load_sound_from_bytes(&wav_bytes(&sfx_samples(slot)))
                    .await
                    .ok();
            }
            if let Some(s) = sound {
                sfx.insert(slot, s);
            }
        }
        let mut music = HashMap::new();
        for (slot, files) in &m.music {
            let mut list = Vec::new();
            for f in files {
                if let Some(bytes) = read_sound(root, f) {
                    match load_sound_from_bytes(&bytes).await {
                        Ok(s) => list.push(s),
                        Err(e) => log::warn!("music {f}: {e}"),
                    }
                }
            }
            if !list.is_empty() {
                music.insert(slot.clone(), list);
            }
        }
        Audio {
            sfx,
            music,
            current: None,
            sfx_gain: 0.8,
            music_gain: 0.5,
            pick: 0,
        }
    }

    pub fn set_gains(&mut self, sfx: f32, music: f32) {
        self.sfx_gain = sfx;
        if (music - self.music_gain).abs() > 0.001 {
            self.music_gain = music;
            if let Some((_, s)) = &self.current {
                set_sound_volume(s, music);
            }
        }
    }

    pub fn play(&self, slot: &str) {
        if self.sfx_gain <= 0.0 {
            return;
        }
        if let Some(s) = self.sfx.get(slot) {
            play_sound(
                s,
                PlaySoundParams {
                    looped: false,
                    volume: self.sfx_gain,
                },
            );
        }
    }

    pub fn set_music(&mut self, cue: MusicCue) {
        if self.current.as_ref().map(|c| c.0) == Some(cue) {
            return;
        }
        if let Some((_, s)) = self.current.take() {
            stop_sound(&s);
        }
        let Some(list) = cue.slot().and_then(|slot| self.music.get(slot)) else {
            return;
        };
        self.pick = self.pick.wrapping_add(1);
        let s = list[self.pick % list.len()].clone();
        play_sound(
            &s,
            PlaySoundParams {
                looped: true,
                volume: self.music_gain,
            },
        );
        self.current = Some((cue, s));
    }
}
