use anyhow::Result;
use ogg::{PacketWriteEndInfo, PacketWriter};
use opus::{Application, Channels, Encoder as OpusEncoder};
use std::io::Cursor;

/// Encodes f32 mono PCM samples into OGG/Opus format.
///
/// Accepts 20ms frames (960 samples at 48kHz) and produces OGG pages.
///
/// # Deviations from brief pseudocode
///
/// The brief used `OggWriter`, `PacketWriteInfo`, `PacketInfo`, and a
/// `finish()` method — none of which exist in `ogg` 0.9. The actual API is
/// `PacketWriter<T>` with `write_packet(data, serial, PacketWriteEndInfo,
/// absgp)`. There is no `finish()` call; the last packet is written with
/// `PacketWriteEndInfo::EndStream` to close the logical bitstream, and the
/// inner writer is extracted via `into_inner()`.
///
/// The `opus` crate's `Encoder::new` takes a `Channels` enum (not a bare
/// integer), so `Channels::Mono` is used instead of `1`.
pub struct OggEncoder {
    opus: OpusEncoder,
    ogg: PacketWriter<'static, Cursor<Vec<u8>>>,
    packet_count: u64,
    sample_rate: u32,
    /// Fixed serial number for this logical bitstream.
    serial: u32,
}

impl OggEncoder {
    pub fn new(sample_rate: u32, bitrate: i32) -> Result<Self> {
        let mut opus = OpusEncoder::new(sample_rate, Channels::Mono, Application::Audio)?;
        opus.set_bitrate(opus::Bitrate::Bits(bitrate))?;

        let ogg = PacketWriter::new(Cursor::new(Vec::new()));

        Ok(Self {
            opus,
            ogg,
            packet_count: 0,
            sample_rate,
            serial: 0x4f475353, // "OGSS" — arbitrary fixed serial
        })
    }

    /// Encode a chunk of f32 samples. Chunks should be 20ms (960 samples at 48kHz).
    pub fn encode(&mut self, samples: &[f32]) -> Result<()> {
        // Opus encoder expects i16 PCM; convert from f32
        let pcm_i16: Vec<i16> = samples
            .iter()
            .map(|&s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
            .collect();

        let mut opus_out = vec![0u8; 4000]; // max Opus frame size
        let encoded = self.opus.encode(&pcm_i16, &mut opus_out)?;

        // Truncate to the actual encoded length. We pass an owned Vec (not a
        // borrowed slice) because PacketWriter<'static, T> requires packet
        // data that satisfies 'static — a local borrow would be rejected by
        // the borrow checker.
        opus_out.truncate(encoded);

        // Absolute granule position: cumulative sample count
        let absgp = (self.packet_count + 1) * 960;

        // Write Opus packet into OGG container.
        // Use EndPage on the first packet so the Opus header (id packet)
        // sits in its own page per the OggOpus encapsulation spec.
        let info = if self.packet_count == 0 {
            PacketWriteEndInfo::EndPage
        } else {
            PacketWriteEndInfo::NormalPacket
        };

        self.ogg
            .write_packet(opus_out, self.serial, info, absgp)?;
        self.packet_count += 1;

        Ok(())
    }

    /// Finalize encoding and return the complete OGG file bytes.
    pub fn finish(mut self) -> Result<Vec<u8>> {
        // Write an empty end-of-stream packet to flush remaining pages and
        // mark the logical bitstream as finished.
        self.ogg.write_packet(
            &[][..],
            self.serial,
            PacketWriteEndInfo::EndStream,
            self.packet_count * 960,
        )?;

        let cursor = self.ogg.into_inner();
        Ok(cursor.into_inner())
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
}
