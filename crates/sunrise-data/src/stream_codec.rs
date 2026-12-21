use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use serde_json::{Map, Value};
use sunrise_abi::{GatewayEvent, GatewayInterceptOutcome};
use zstd::stream::raw::{Decoder as ZstdRawDecoder, Encoder as ZstdRawEncoder, InBuffer, Operation, OutBuffer};

use crate::error::DataError;
use crate::proto::GatewayPipeline;

pub const ZLIB_FLUSH_SUFFIX: [u8; 4] = [0x00, 0x00, 0xFF, 0xFF];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayCompression {
    None,
    ZlibStream,
    ZstdStream,
}

impl GatewayCompression {
    pub fn from_query_value(value: Option<&str>) -> Self {
        match value.map(|v| v.to_ascii_lowercase()).as_deref() {
            Some("zlib-stream") => Self::ZlibStream,
            Some("zstd-stream") => Self::ZstdStream,
            _ => Self::None,
        }
    }

    pub fn from_uri_query(query: Option<&str>) -> Self {
        let Some(query) = query else {
            return Self::None;
        };
        for pair in query.split('&') {
            if let Some((key, val)) = pair.split_once('=') {
                if key.eq_ignore_ascii_case("compress") {
                    return Self::from_query_value(Some(val));
                }
            }
        }
        Self::None
    }
}

pub struct ZlibStreamDecompressor {
    inner: Decompress,
    pending: Vec<u8>,
}

impl Default for ZlibStreamDecompressor {
    fn default() -> Self {
        Self::new()
    }
}

impl ZlibStreamDecompressor {
    pub fn new() -> Self {
        Self {
            inner: Decompress::new(true),
            pending: Vec::new(),
        }
    }

    pub fn push_chunk(&mut self, chunk: &[u8]) -> Result<Option<Vec<u8>>, DataError> {
        self.pending.extend_from_slice(chunk);
        if self.pending.len() < ZLIB_FLUSH_SUFFIX.len()
            || !self.pending.ends_with(&ZLIB_FLUSH_SUFFIX)
        {
            return Ok(None);
        }

        let input = std::mem::take(&mut self.pending);
        let mut out = Vec::with_capacity(input.len().saturating_mul(2).max(256));
        let mut consumed = 0usize;
        let mut scratch = vec![0u8; 4096];

        loop {
            let before_in = self.inner.total_in();
            let before_out = self.inner.total_out();
            let status = self
                .inner
                .decompress(&input[consumed..], &mut scratch, FlushDecompress::Sync)
                .map_err(|err| DataError::Codec(err.to_string()))?;
            let read = (self.inner.total_in() - before_in) as usize;
            let written = (self.inner.total_out() - before_out) as usize;
            consumed += read;
            out.extend_from_slice(&scratch[..written]);

            if consumed >= input.len() && written < scratch.len() {
                break;
            }
            if read == 0 && written == 0 {
                if matches!(status, Status::StreamEnd) {
                    break;
                }
                if consumed >= input.len() {
                    break;
                }
                return Err(DataError::Codec("zlib-stream made no progress".to_string()));
            }
        }

        Ok(Some(out))
    }
}

pub struct ZlibStreamCompressor {
    inner: Compress,
}

impl Default for ZlibStreamCompressor {
    fn default() -> Self {
        Self::new(Compression::default())
    }
}

impl ZlibStreamCompressor {
    pub fn new(level: Compression) -> Self {
        Self {
            inner: Compress::new(level, true),
        }
    }

    pub fn compress_frame(&mut self, plain: &[u8]) -> Result<Vec<u8>, DataError> {
        let mut out = Vec::with_capacity(plain.len() + 32);
        let mut consumed = 0usize;
        let mut scratch = vec![0u8; 4096];

        loop {
            let before_in = self.inner.total_in();
            let before_out = self.inner.total_out();
            self.inner
                .compress(&plain[consumed..], &mut scratch, FlushCompress::Sync)
                .map_err(|err| DataError::Codec(err.to_string()))?;
            let read = (self.inner.total_in() - before_in) as usize;
            let written = (self.inner.total_out() - before_out) as usize;
            consumed += read;
            out.extend_from_slice(&scratch[..written]);

            if consumed >= plain.len() && out.ends_with(&ZLIB_FLUSH_SUFFIX) {
                break;
            }
            if read == 0 && written == 0 {
                if consumed >= plain.len() {
                    break;
                }
                return Err(DataError::Codec("zlib-stream compress made no progress".to_string()));
            }
        }
        Ok(out)
    }
}

pub struct ZstdStreamDecompressor {
    inner: ZstdRawDecoder<'static>,
}

impl ZstdStreamDecompressor {
    pub fn new() -> Result<Self, DataError> {
        let inner = ZstdRawDecoder::new().map_err(|err| DataError::Codec(err.to_string()))?;
        Ok(Self { inner })
    }

    pub fn decompress_chunk(&mut self, chunk: &[u8]) -> Result<Vec<u8>, DataError> {
        let mut out = Vec::with_capacity(chunk.len().saturating_mul(2).max(256));
        let mut scratch = vec![0u8; 8192];
        let mut in_pos = 0usize;

        while in_pos < chunk.len() {
            let mut in_buf = InBuffer::around(&chunk[in_pos..]);
            let mut out_buf = OutBuffer::around(&mut scratch[..]);
            let _hint = self
                .inner
                .run(&mut in_buf, &mut out_buf)
                .map_err(|err| DataError::Codec(err.to_string()))?;
            let read = in_buf.pos();
            let written = out_buf.pos();
            in_pos += read;
            out.extend_from_slice(&scratch[..written]);
            if read == 0 && written == 0 {
                return Err(DataError::Codec("zstd-stream decode made no progress".to_string()));
            }
        }

        loop {
            let mut out_buf = OutBuffer::around(&mut scratch[..]);
            let rem = self
                .inner
                .flush(&mut out_buf)
                .map_err(|err| DataError::Codec(err.to_string()))?;
            let written = out_buf.pos();
            out.extend_from_slice(&scratch[..written]);
            if rem == 0 || written == 0 {
                break;
            }
        }

        Ok(out)
    }
}

pub struct ZstdStreamCompressor {
    inner: ZstdRawEncoder<'static>,
}

impl ZstdStreamCompressor {
    pub fn new(level: i32) -> Result<Self, DataError> {
        let inner = ZstdRawEncoder::new(level).map_err(|err| DataError::Codec(err.to_string()))?;
        Ok(Self { inner })
    }

    pub fn compress_frame(&mut self, plain: &[u8]) -> Result<Vec<u8>, DataError> {
        let mut out = Vec::with_capacity(plain.len() + 64);
        let mut scratch = vec![0u8; 8192];
        let mut in_pos = 0usize;

        while in_pos < plain.len() {
            let mut in_buf = InBuffer::around(&plain[in_pos..]);
            let mut out_buf = OutBuffer::around(&mut scratch[..]);
            self.inner
                .run(&mut in_buf, &mut out_buf)
                .map_err(|err| DataError::Codec(err.to_string()))?;
            let read = in_buf.pos();
            let written = out_buf.pos();
            in_pos += read;
            out.extend_from_slice(&scratch[..written]);
            if read == 0 && written == 0 {
                return Err(DataError::Codec("zstd-stream compress made no progress".to_string()));
            }
        }

        loop {
            let mut out_buf = OutBuffer::around(&mut scratch[..]);
            let rem = self
                .inner
                .flush(&mut out_buf)
                .map_err(|err| DataError::Codec(err.to_string()))?;
            let written = out_buf.pos();
            out.extend_from_slice(&scratch[..written]);
            if rem == 0 {
                break;
            }
        }

        Ok(out)
    }
}

enum StreamDecoder {
    None,
    Zlib(ZlibStreamDecompressor),
    Zstd(ZstdStreamDecompressor),
}

enum StreamEncoder {
    None,
    Zlib(ZlibStreamCompressor),
    Zstd(ZstdStreamCompressor),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeqTracker {
    last_upstream_seq: Option<u64>,
    last_forwarded_seq: Option<u64>,
    dropped_count: u64,
    mutated_count: u64,
    injected_count: u64,
}

impl SeqTracker {
    pub fn record_upstream(&mut self, seq: u64) {
        self.last_upstream_seq = Some(match self.last_upstream_seq {
            Some(prev) => prev.max(seq),
            None => seq,
        });
    }

    pub fn record_forwarded(&mut self, seq: u64) {
        self.last_forwarded_seq = Some(match self.last_forwarded_seq {
            Some(prev) => prev.max(seq),
            None => seq,
        });
    }

    pub fn record_drop(&mut self) {
        self.dropped_count = self.dropped_count.saturating_add(1);
    }

    pub fn record_mutation(&mut self) {
        self.mutated_count = self.mutated_count.saturating_add(1);
    }

    pub fn record_injection(&mut self) {
        self.injected_count = self.injected_count.saturating_add(1);
    }

    pub fn last_upstream_seq(&self) -> Option<u64> {
        self.last_upstream_seq
    }

    pub fn last_forwarded_seq(&self) -> Option<u64> {
        self.last_forwarded_seq
    }

    pub fn dropped_count(&self) -> u64 {
        self.dropped_count
    }

    pub fn mutated_count(&self) -> u64 {
        self.mutated_count
    }

    pub fn injected_count(&self) -> u64 {
        self.injected_count
    }
}

pub struct InboundWireResult {
    pub wire_bytes: Option<Vec<u8>>,
    pub effective_event: Option<GatewayEvent>,
}

pub struct GatewayStreamRelay {
    compression: GatewayCompression,
    decoder: StreamDecoder,
    encoder: StreamEncoder,
    seq: SeqTracker,
}

impl GatewayStreamRelay {
    pub fn new(compression: GatewayCompression) -> Result<Self, DataError> {
        let (decoder, encoder) = match compression {
            GatewayCompression::None => (StreamDecoder::None, StreamEncoder::None),
            GatewayCompression::ZlibStream => (
                StreamDecoder::Zlib(ZlibStreamDecompressor::new()),
                StreamEncoder::Zlib(ZlibStreamCompressor::default()),
            ),
            GatewayCompression::ZstdStream => (
                StreamDecoder::Zstd(ZstdStreamDecompressor::new()?),
                StreamEncoder::Zstd(ZstdStreamCompressor::new(3)?),
            ),
        };
        Ok(Self {
            compression,
            decoder,
            encoder,
            seq: SeqTracker::default(),
        })
    }

    pub fn compression(&self) -> GatewayCompression {
        self.compression
    }

    pub fn seq_tracker(&self) -> &SeqTracker {
        &self.seq
    }

    pub fn decode_upstream_chunk(&mut self, chunk: &[u8]) -> Result<Option<String>, DataError> {
        let bytes = match &mut self.decoder {
            StreamDecoder::None => Some(chunk.to_vec()),
            StreamDecoder::Zlib(dec) => dec.push_chunk(chunk)?,
            StreamDecoder::Zstd(dec) => Some(dec.decompress_chunk(chunk)?),
        };
        match bytes {
            Some(buf) => {
                let text = String::from_utf8(buf)
                    .map_err(|err| DataError::Codec(format!("invalid utf-8 frame: {err}")))?;
                Ok(Some(text))
            }
            None => Ok(None),
        }
    }

    pub fn encode_downstream_frame(&mut self, json: &str) -> Result<Vec<u8>, DataError> {
        match &mut self.encoder {
            StreamEncoder::None => Ok(json.as_bytes().to_vec()),
            StreamEncoder::Zlib(enc) => enc.compress_frame(json.as_bytes()),
            StreamEncoder::Zstd(enc) => enc.compress_frame(json.as_bytes()),
        }
    }

    pub fn process_inbound_chunk(
        &mut self,
        chunk: &[u8],
        pipeline: &GatewayPipeline,
    ) -> Result<InboundWireResult, DataError> {
        let Some(frame_json) = self.decode_upstream_chunk(chunk)? else {
            return Ok(InboundWireResult {
                wire_bytes: None,
                effective_event: None,
            });
        };

        let Ok(envelope) = serde_json::from_str::<Value>(&frame_json) else {
            let encoded = self.encode_downstream_frame(&frame_json)?;
            return Ok(InboundWireResult {
                wire_bytes: Some(encoded),
                effective_event: None,
            });
        };

        let seq_num = envelope.get("s").and_then(Value::as_u64);
        if let Some(s) = seq_num {
            self.seq.record_upstream(s);
        }

        let op = envelope.get("op").and_then(Value::as_u64);
        let event_name = envelope.get("t").and_then(Value::as_str);

        if op == Some(0) {
            if let Some(name) = event_name {
                let d_json = envelope
                    .get("d")
                    .map(|val| serde_json::to_string(val))
                    .transpose()?
                    .unwrap_or_else(|| "null".to_string());
                let event = GatewayEvent {
                    name: name.to_string(),
                    domain_id: 0,
                    payload_json: d_json,
                    seq: seq_num,
                    synthetic: false,
                };
                let (outcome, effective) = pipeline.process_inbound(&event);
                return match outcome {
                    GatewayInterceptOutcome::Drop => {
                        self.seq.record_drop();
                        Ok(InboundWireResult {
                            wire_bytes: None,
                            effective_event: None,
                        })
                    }
                    GatewayInterceptOutcome::Pass => {
                        if let Some(s) = seq_num {
                            self.seq.record_forwarded(s);
                        }
                        let encoded = self.encode_downstream_frame(&frame_json)?;
                        Ok(InboundWireResult {
                            wire_bytes: Some(encoded),
                            effective_event: effective,
                        })
                    }
                    GatewayInterceptOutcome::MutateJson(mutated_json) => {
                        self.seq.record_mutation();
                        let rebuilt = rebuild_dispatch_envelope(name, seq_num, &mutated_json)?;
                        if let Some(s) = seq_num {
                            self.seq.record_forwarded(s);
                        }
                        let encoded = self.encode_downstream_frame(&rebuilt)?;
                        Ok(InboundWireResult {
                            wire_bytes: Some(encoded),
                            effective_event: effective,
                        })
                    }
                };
            }
        }

        if let Some(s) = seq_num {
            self.seq.record_forwarded(s);
        }
        let encoded = self.encode_downstream_frame(&frame_json)?;
        Ok(InboundWireResult {
            wire_bytes: Some(encoded),
            effective_event: None,
        })
    }

    pub fn process_outbound_json(
        &mut self,
        frame_json: &str,
        pipeline: &GatewayPipeline,
    ) -> Result<Option<String>, DataError> {
        let Ok(mut envelope) = serde_json::from_str::<Value>(frame_json) else {
            return Ok(Some(frame_json.to_string()));
        };

        let op = envelope.get("op").and_then(Value::as_u64).unwrap_or(0);
        if op == 6 {
            if let Some(upstream_s) = self.seq.last_upstream_seq() {
                if let Some(d_obj) = envelope.get_mut("d").and_then(Value::as_object_mut) {
                    let client_s = d_obj.get("seq").and_then(Value::as_u64).unwrap_or(0);
                    if client_s < upstream_s {
                        d_obj.insert("seq".to_string(), Value::from(upstream_s));
                    }
                }
            }
        }

        let op_name = format!("OP_{op}");
        let d_json = envelope
            .get("d")
            .map(serde_json::to_string)
            .transpose()?
            .unwrap_or_else(|| "null".to_string());
        let event = GatewayEvent {
            name: op_name,
            domain_id: 0,
            payload_json: d_json,
            seq: None,
            synthetic: false,
        };
        match pipeline.process_outbound(&event) {
            GatewayInterceptOutcome::Drop => Ok(None),
            GatewayInterceptOutcome::Pass => Ok(Some(serde_json::to_string(&envelope)?)),
            GatewayInterceptOutcome::MutateJson(mutated) => {
                let parsed: Value = serde_json::from_str(&mutated)?;
                if let Some(obj) = envelope.as_object_mut() {
                    if parsed.get("op").is_some() && parsed.get("d").is_some() {
                        return Ok(Some(serde_json::to_string(&parsed)?));
                    }
                    obj.insert("d".to_string(), parsed);
                }
                Ok(Some(serde_json::to_string(&envelope)?))
            }
        }
    }

    pub fn encode_synthetic_frame(
        &mut self,
        event_name: &str,
        d_json: &str,
    ) -> Result<Vec<u8>, DataError> {
        let parsed_d: Value = serde_json::from_str(d_json)?;
        let mut envelope = Map::new();
        envelope.insert("op".to_string(), Value::from(0));
        envelope.insert("t".to_string(), Value::from(event_name));
        envelope.insert("s".to_string(), Value::Null);
        envelope.insert("d".to_string(), parsed_d);
        let text = serde_json::to_string(&Value::Object(envelope))?;
        self.seq.record_injection();
        self.encode_downstream_frame(&text)
    }
}

fn rebuild_dispatch_envelope(
    event_name: &str,
    original_seq: Option<u64>,
    mutated_json: &str,
) -> Result<String, DataError> {
    let parsed: Value = serde_json::from_str(mutated_json)?;
    let d_value = if parsed.is_object()
        && parsed.get("op").is_some()
        && parsed.get("t").is_some()
        && parsed.get("d").is_some()
    {
        parsed.get("d").cloned().unwrap_or(Value::Null)
    } else {
        parsed
    };
    let mut envelope = Map::new();
    envelope.insert("op".to_string(), Value::from(0));
    envelope.insert("t".to_string(), Value::from(event_name));
    envelope.insert(
        "s".to_string(),
        original_seq.map(Value::from).unwrap_or(Value::Null),
    );
    envelope.insert("d".to_string(), d_value);
    Ok(serde_json::to_string(&Value::Object(envelope))?)
}
