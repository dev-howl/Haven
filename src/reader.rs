//! Decodes one file into interleaved stereo f32 (optionally linear-resampled).
use anyhow::{anyhow, Result};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};
use symphonia::core::{
    audio::SampleBuffer,
    codecs::{Decoder, DecoderOptions},
    errors::Error as SErr,
    formats::{FormatOptions, FormatReader, SeekMode, SeekTo},
    io::{MediaSource, MediaSourceStream},
    meta::MetadataOptions,
    probe::Hint,
    units::Time,
};

pub struct Reader {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    pub rate: u32,
    out_rate: u32,
    sb: Option<SampleBuffer<f32>>,
    stereo: Vec<f32>,
    buf: Vec<f32>,
    frac: f64,
    last: [f32; 2],
}

struct Mp4Source {
    file: File,
    len: u64,
}

impl Read for Mp4Source {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}

impl Seek for Mp4Source {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.file.seek(pos)
    }
}

impl MediaSource for Mp4Source {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}

// Some M4A exporters leave a few bytes after the final complete top-level box.
// Report the box boundary to the demuxer so it doesn't read an incomplete header.
fn mp4_box_end(file: &mut File, len: u64) -> io::Result<u64> {
    let mut offset = 0;
    let mut has_movie = false;
    while len - offset >= 8 {
        file.seek(SeekFrom::Start(offset))?;
        let mut header = [0; 8];
        file.read_exact(&mut header)?;
        let kind = &header[4..];
        if offset == 0 && kind != b"ftyp" {
            return Ok(len);
        }
        let size = match u32::from_be_bytes(header[..4].try_into().unwrap()) {
            0 => return Ok(len),
            1 if len - offset >= 16 => {
                let mut extended = [0; 8];
                file.read_exact(&mut extended)?;
                let size = u64::from_be_bytes(extended);
                if size < 16 {
                    return Ok(len);
                }
                size
            }
            size => u64::from(size),
        };
        if size < 8 || size > len - offset {
            return Ok(len);
        }
        has_movie |= kind == b"moov";
        offset += size;
    }
    Ok(if has_movie { offset } else { len })
}

#[cfg(test)]
#[test]
#[ignore = "requires an external M4A sample"]
fn decode_m4a_sample() {
    let path = std::env::var_os("HAVEN_AUDIO_SAMPLE").expect("set HAVEN_AUDIO_SAMPLE");
    let mut reader = Reader::open(Path::new(&path)).unwrap();
    let mut frames = 0;
    while let Some(chunk) = reader.next_chunk() {
        frames += chunk.len() / 2;
    }
    assert!(frames > 0);
    eprintln!("Decoded {frames} stereo frames at {} Hz", reader.rate);
}

impl Reader {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let extension = path.extension().and_then(|e| e.to_str());
        let source: Box<dyn MediaSource> = if extension.is_some_and(|ext| {
            ext.eq_ignore_ascii_case("m4a") || ext.eq_ignore_ascii_case("mp4")
        }) {
            let file_len = file.metadata()?.len();
            let len = mp4_box_end(&mut file, file_len)?;
            file.rewind()?;
            Box::new(Mp4Source { file, len })
        } else {
            Box::new(file)
        };
        let mss = MediaSourceStream::new(source, Default::default());
        let mut hint = Hint::new();
        if let Some(e) = extension {
            hint.with_extension(e);
        }
        let fmt_opts = FormatOptions {
            enable_gapless: true,
            ..Default::default()
        };
        let probed = symphonia::default::get_probe().format(
            &hint,
            mss,
            &fmt_opts,
            &MetadataOptions::default(),
        )?;
        let format = probed.format;
        let track = format
            .default_track()
            .ok_or_else(|| anyhow!("no audio track"))?;
        let rate = track
            .codec_params
            .sample_rate
            .ok_or_else(|| anyhow!("unknown sample rate"))?;
        let track_id = track.id;
        let decoder = symphonia::default::get_codecs()
            .make(&track.codec_params, &DecoderOptions::default())?;
        Ok(Self {
            format,
            decoder,
            track_id,
            rate,
            out_rate: rate,
            sb: None,
            stereo: vec![],
            buf: vec![],
            frac: 0.0,
            last: [0.0; 2],
        })
    }

    pub fn set_out_rate(&mut self, r: u32) {
        self.out_rate = r;
    }

    pub fn seek(&mut self, secs: f64) {
        let _ = self.format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time: Time::from(secs),
                track_id: Some(self.track_id),
            },
        );
        self.decoder.reset();
        self.frac = 0.0;
        self.last = [0.0; 2];
    }

    /// Next block of interleaved stereo f32 at `out_rate`; None at end of stream.
    pub fn next_chunk(&mut self) -> Option<&[f32]> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(_) => return None,
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(d) => {
                    let spec = *d.spec();
                    let ch = spec.channels.count().max(1);
                    let cap = d.capacity();
                    if self.sb.as_ref().map_or(true, |s| s.capacity() < cap * ch) {
                        self.sb = Some(SampleBuffer::new(cap as u64, spec));
                    }
                    let sb = self.sb.as_mut().unwrap();
                    sb.copy_interleaved_ref(d);
                    self.stereo.clear();
                    for f in sb.samples().chunks_exact(ch) {
                        self.stereo.push(f[0]);
                        self.stereo.push(if ch > 1 { f[1] } else { f[0] });
                    }
                }
                Err(SErr::DecodeError(_)) => continue,
                Err(_) => return None,
            }
            if self.out_rate == self.rate {
                return Some(&self.stereo);
            }
            self.resample();
            return Some(&self.buf);
        }
    }

    /// Fallback only: used when the device can't run at the file's native rate.
    fn resample(&mut self) {
        self.buf.clear();
        let n = (self.stereo.len() / 2) as isize;
        let step = self.rate as f64 / self.out_rate as f64;
        let mut pos = self.frac;
        let get = |i: isize, s: &Vec<f32>, last: &[f32; 2], c: usize| -> f32 {
            if i < 0 {
                last[c]
            } else {
                s[i as usize * 2 + c]
            }
        };
        while (pos.floor() as isize) + 1 <= n - 1 {
            let i = pos.floor() as isize;
            let t = (pos - i as f64) as f32;
            for c in 0..2 {
                let a = get(i, &self.stereo, &self.last, c);
                let b = get(i + 1, &self.stereo, &self.last, c);
                self.buf.push(a + (b - a) * t);
            }
            pos += step;
        }
        if n > 0 {
            self.last = [
                self.stereo[(n as usize - 1) * 2],
                self.stereo[(n as usize - 1) * 2 + 1],
            ];
        }
        self.frac = pos - n as f64;
    }
}
