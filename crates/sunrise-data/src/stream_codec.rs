use std::borrow::Cow;

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value};
use sunrise_abi::{GatewayEvent, GatewayEventRef, GatewayInterceptOutcome};
use zstd::stream::raw::{Decoder as ZstdRawDecoder, Encoder as ZstdRawEncoder, InBuffer, Operation, OutBuffer};

use crate::error::DataError;
use crate::proto::GatewayPipeline;
use crate::shadow_store::ShadowStore;

pub const ZLIB_FLUSH_SUFFIX: [u8; 4] = [0x00, 0x00, 0xFF, 0xFF];
const MAX_KEPT_PENDING: usize = 64 * 1024;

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
    scratch: [u8; 4096],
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
            scratch: [0u8; 4096],
        }
    }

    pub fn push_chunk(&mut self, chunk: &[u8]) -> Result<Option<Vec<u8>>, DataError> {
        self.pending.extend_from_slice(chunk);
        if self.pending.len() < ZLIB_FLUSH_SUFFIX.len()
            || !self.pending.ends_with(&ZLIB_FLUSH_SUFFIX)
        {
            return Ok(None);
        }

        let result = (|| {
            let mut out = Vec::with_capacity(self.pending.len().saturating_mul(2).max(256));
            let mut consumed = 0usize;

            loop {
                let before_in = self.inner.total_in();
                let before_out = self.inner.total_out();
                let status = self
                    .inner
                    .decompress(
                        &self.pending[consumed..],
                        &mut self.scratch,
                        FlushDecompress::Sync,
                    )
                    .map_err(|err| DataError::Codec(err.to_string()))?;
                let read = (self.inner.total_in() - before_in) as usize;
                let written = (self.inner.total_out() - before_out) as usize;
                consumed += read;
                out.extend_from_slice(&self.scratch[..written]);

                if consumed >= self.pending.len() && written < self.scratch.len() {
                    break;
                }
                if read == 0 && written == 0 {
                    if matches!(status, Status::StreamEnd) {
                        break;
                    }
                    if consumed >= self.pending.len() {
                        break;
                    }
                    return Err(DataError::Codec("zlib-stream made no progress".to_string()));
                }
            }

            Ok(Some(out))
        })();

        self.pending.clear();
        self.pending.shrink_to(MAX_KEPT_PENDING);
        result
    }
}

pub struct ZlibStreamCompressor {
    inner: Compress,
    scratch: [u8; 4096],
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
            scratch: [0u8; 4096],
        }
    }

    pub fn compress_frame(&mut self, plain: &[u8]) -> Result<Vec<u8>, DataError> {
        let mut out = Vec::with_capacity(plain.len() + 32);
        let mut consumed = 0usize;

        loop {
            let before_in = self.inner.total_in();
            let before_out = self.inner.total_out();
            self.inner
                .compress(&plain[consumed..], &mut self.scratch, FlushCompress::Sync)
                .map_err(|err| DataError::Codec(err.to_string()))?;
            let read = (self.inner.total_in() - before_in) as usize;
            let written = (self.inner.total_out() - before_out) as usize;
            consumed += read;
            out.extend_from_slice(&self.scratch[..written]);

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
    scratch: Box<[u8; 8192]>,
}

impl ZstdStreamDecompressor {
    pub fn new() -> Result<Self, DataError> {
        let inner = ZstdRawDecoder::new().map_err(|err| DataError::Codec(err.to_string()))?;
        Ok(Self {
            inner,
            scratch: Box::new([0u8; 8192]),
        })
    }

    pub fn decompress_chunk(&mut self, chunk: &[u8]) -> Result<Vec<u8>, DataError> {
        let mut out = Vec::with_capacity(chunk.len().saturating_mul(2).max(256));
        let mut in_pos = 0usize;

        while in_pos < chunk.len() {
            let mut in_buf = InBuffer::around(&chunk[in_pos..]);
            let mut out_buf = OutBuffer::around(&mut self.scratch[..]);
            let _hint = self
                .inner
                .run(&mut in_buf, &mut out_buf)
                .map_err(|err| DataError::Codec(err.to_string()))?;
            let read = in_buf.pos();
            let written = out_buf.pos();
            in_pos += read;
            out.extend_from_slice(&self.scratch[..written]);
            if read == 0 && written == 0 {
                return Err(DataError::Codec("zstd-stream decode made no progress".to_string()));
            }
        }

        loop {
            let mut out_buf = OutBuffer::around(&mut self.scratch[..]);
            let rem = self
                .inner
                .flush(&mut out_buf)
                .map_err(|err| DataError::Codec(err.to_string()))?;
            let written = out_buf.pos();
            out.extend_from_slice(&self.scratch[..written]);
            if rem == 0 || written == 0 {
                break;
            }
        }

        Ok(out)
    }
}

pub struct ZstdStreamCompressor {
    inner: ZstdRawEncoder<'static>,
    scratch: Box<[u8; 8192]>,
}

impl ZstdStreamCompressor {
    pub fn new(level: i32) -> Result<Self, DataError> {
        let inner = ZstdRawEncoder::new(level).map_err(|err| DataError::Codec(err.to_string()))?;
        Ok(Self {
            inner,
            scratch: Box::new([0u8; 8192]),
        })
    }

    pub fn compress_frame(&mut self, plain: &[u8]) -> Result<Vec<u8>, DataError> {
        let mut out = Vec::with_capacity(plain.len() + 64);
        let mut in_pos = 0usize;

        while in_pos < plain.len() {
            let mut in_buf = InBuffer::around(&plain[in_pos..]);
            let mut out_buf = OutBuffer::around(&mut self.scratch[..]);
            self.inner
                .run(&mut in_buf, &mut out_buf)
                .map_err(|err| DataError::Codec(err.to_string()))?;
            let read = in_buf.pos();
            let written = out_buf.pos();
            in_pos += read;
            out.extend_from_slice(&self.scratch[..written]);
            if read == 0 && written == 0 {
                return Err(DataError::Codec("zstd-stream compress made no progress".to_string()));
            }
        }

        loop {
            let mut out_buf = OutBuffer::around(&mut self.scratch[..]);
            let rem = self
                .inner
                .flush(&mut out_buf)
                .map_err(|err| DataError::Codec(err.to_string()))?;
            let written = out_buf.pos();
            out.extend_from_slice(&self.scratch[..written]);
            if rem == 0 {
                break;
            }
        }

        Ok(out)
    }
}

enum StreamDecoder {
    None,
    Zlib(Box<ZlibStreamDecompressor>),
    Zstd(ZstdStreamDecompressor),
}

enum StreamEncoder {
    None,
    Zlib(Box<ZlibStreamCompressor>),
    Zstd(ZstdStreamCompressor),
}

type InboundProcessResult<'a> = Result<(Option<Cow<'a, [u8]>>, Option<GatewayEvent>), DataError>;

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
                StreamDecoder::Zlib(Box::new(ZlibStreamDecompressor::new())),
                StreamEncoder::Zlib(Box::new(ZlibStreamCompressor::default())),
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

    fn encode_downstream_cow<'a>(
        &mut self,
        raw_chunk: &'a [u8],
        frame_json: &str,
    ) -> Result<Cow<'a, [u8]>, DataError> {
        match &mut self.encoder {
            StreamEncoder::None => Ok(Cow::Borrowed(raw_chunk)),
            StreamEncoder::Zlib(enc) => Ok(Cow::Owned(enc.compress_frame(frame_json.as_bytes())?)),
            StreamEncoder::Zstd(enc) => Ok(Cow::Owned(enc.compress_frame(frame_json.as_bytes())?)),
        }
    }

    pub fn process_inbound_chunk_with_store<'a>(
        &mut self,
        chunk: &'a [u8],
        pipeline: &GatewayPipeline,
        shadow_store: Option<&ShadowStore>,
    ) -> Result<Option<Cow<'a, [u8]>>, DataError> {
        let (wire, _) = self.process_inbound_inner(chunk, pipeline, shadow_store, false)?;
        Ok(wire)
    }

    pub fn process_inbound_chunk(
        &mut self,
        chunk: &[u8],
        pipeline: &GatewayPipeline,
    ) -> Result<InboundWireResult, DataError> {
        let (wire, effective_event) = self.process_inbound_inner(chunk, pipeline, None, true)?;
        Ok(InboundWireResult {
            wire_bytes: wire.map(Cow::into_owned),
            effective_event,
        })
    }

    fn process_inbound_inner<'a>(
        &mut self,
        chunk: &'a [u8],
        pipeline: &GatewayPipeline,
        shadow_store: Option<&ShadowStore>,
        want_effective_event: bool,
    ) -> InboundProcessResult<'a> {
        let frame_json: Cow<'a, str> = match &mut self.decoder {
            StreamDecoder::None => {
                let text = std::str::from_utf8(chunk)
                    .map_err(|err| DataError::Codec(format!("invalid utf-8 frame: {err}")))?;
                Cow::Borrowed(text)
            }
            StreamDecoder::Zlib(dec) => match dec.push_chunk(chunk)? {
                Some(buf) => Cow::Owned(
                    String::from_utf8(buf)
                        .map_err(|err| DataError::Codec(format!("invalid utf-8 frame: {err}")))?,
                ),
                None => return Ok((None, None)),
            },
            StreamDecoder::Zstd(dec) => {
                let buf = dec.decompress_chunk(chunk)?;
                Cow::Owned(
                    String::from_utf8(buf)
                        .map_err(|err| DataError::Codec(format!("invalid utf-8 frame: {err}")))?,
                )
            }
        };

        let Ok(envelope) = serde_json::from_str::<RawGatewayEnvelope<'_>>(&frame_json) else {
            let encoded = self.encode_downstream_cow(chunk, &frame_json)?;
            return Ok((Some(encoded), None));
        };

        let seq_num = envelope.s;
        if let Some(s) = seq_num {
            self.seq.record_upstream(s);
        }

        if envelope.op == Some(0) {
            if let Some(name) = envelope.t.as_deref() {
                let d_slice = envelope.d.map(RawValue::get).unwrap_or("null");
                let event = GatewayEventRef {
                    name,
                    domain_id: 0,
                    payload_json: d_slice,
                    seq: seq_num,
                    synthetic: false,
                };
                return match pipeline.process_inbound_ref(event) {
                    GatewayInterceptOutcome::Drop => {
                        self.seq.record_drop();
                        Ok((None, None))
                    }
                    GatewayInterceptOutcome::Pass => {
                        if let Some(s) = seq_num {
                            self.seq.record_forwarded(s);
                        }
                        if let Some(store) = shadow_store {
                            let _ = store.ingest_event(name, d_slice);
                        }
                        let effective = want_effective_event.then(|| GatewayEvent {
                            name: name.to_owned(),
                            domain_id: 0,
                            payload_json: d_slice.to_owned(),
                            seq: seq_num,
                            synthetic: false,
                        });
                        let encoded = self.encode_downstream_cow(chunk, &frame_json)?;
                        Ok((Some(encoded), effective))
                    }
                    GatewayInterceptOutcome::MutateJson(mutated_json) => {
                        let Ok(rebuilt) =
                            rebuild_dispatch_envelope(name, seq_num, &mutated_json)
                        else {
                            if let Some(s) = seq_num {
                                self.seq.record_forwarded(s);
                            }
                            let encoded = self.encode_downstream_cow(chunk, &frame_json)?;
                            return Ok((Some(encoded), None));
                        };
                        self.seq.record_mutation();
                        if let Some(s) = seq_num {
                            self.seq.record_forwarded(s);
                        }
                        if let Some(store) = shadow_store {
                            let _ = store.ingest_event(name, &mutated_json);
                        }
                        let effective = want_effective_event.then(|| GatewayEvent {
                            name: name.to_owned(),
                            domain_id: 0,
                            payload_json: mutated_json,
                            seq: seq_num,
                            synthetic: false,
                        });
                        let encoded = match &mut self.encoder {
                            StreamEncoder::None => Cow::Owned(rebuilt.into_bytes()),
                            StreamEncoder::Zlib(enc) => {
                                Cow::Owned(enc.compress_frame(rebuilt.as_bytes())?)
                            }
                            StreamEncoder::Zstd(enc) => {
                                Cow::Owned(enc.compress_frame(rebuilt.as_bytes())?)
                            }
                        };
                        Ok((Some(encoded), effective))
                    }
                };
            }
        }

        if let Some(s) = seq_num {
            self.seq.record_forwarded(s);
        }
        let encoded = self.encode_downstream_cow(chunk, &frame_json)?;
        Ok((Some(encoded), None))
    }

    pub fn process_outbound_json(
        &mut self,
        frame_json: &str,
        pipeline: &GatewayPipeline,
    ) -> Result<Option<String>, DataError> {
        let Ok(envelope) = serde_json::from_str::<RawGatewayEnvelope<'_>>(frame_json) else {
            return Ok(Some(frame_json.to_string()));
        };

        let op = envelope.op.unwrap_or(0);
        let mut rewritten_d: Option<(Value, String)> = None;
        if op == 6 {
            if let Some(upstream_s) = self.seq.last_upstream_seq() {
                if let Some(raw_d) = envelope.d {
                    if let Ok(mut d_val) = serde_json::from_str::<Value>(raw_d.get()) {
                        if let Some(d_obj) = d_val.as_object_mut() {
                            let client_s = d_obj.get("seq").and_then(Value::as_u64).unwrap_or(0);
                            if client_s < upstream_s {
                                d_obj.insert("seq".to_string(), Value::from(upstream_s));
                                let serialized_d = serde_json::to_string(&d_val)?;
                                rewritten_d = Some((d_val, serialized_d));
                            }
                        }
                    }
                }
            }
        }

        let op_name = format_op_name(op);
        let d_slice = rewritten_d
            .as_ref()
            .map(|(_, s)| s.as_str())
            .unwrap_or_else(|| envelope.d.map(RawValue::get).unwrap_or("null"));
        let event = GatewayEventRef {
            name: op_name.as_ref(),
            domain_id: 0,
            payload_json: d_slice,
            seq: None,
            synthetic: false,
        };

        match pipeline.process_outbound_ref(event) {
            GatewayInterceptOutcome::Drop => Ok(None),
            GatewayInterceptOutcome::Pass => {
                if let Some((d_val, _)) = rewritten_d {
                    let mut full_envelope: Value = serde_json::from_str(frame_json)?;
                    if let Some(obj) = full_envelope.as_object_mut() {
                        obj.insert("d".to_string(), d_val);
                    }
                    Ok(Some(serde_json::to_string(&full_envelope)?))
                } else {
                    Ok(Some(frame_json.to_string()))
                }
            }
            GatewayInterceptOutcome::MutateJson(mutated) => {
                let parsed: Value = serde_json::from_str(&mutated)?;
                if parsed.get("op").is_some() && parsed.get("d").is_some() {
                    return Ok(Some(serde_json::to_string(&parsed)?));
                }
                let mut full_envelope: Value = serde_json::from_str(frame_json)?;
                if let Some(obj) = full_envelope.as_object_mut() {
                    obj.insert("d".to_string(), parsed);
                }
                Ok(Some(serde_json::to_string(&full_envelope)?))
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

#[derive(Deserialize)]
struct RawGatewayEnvelope<'a> {
    #[serde(default)]
    op: Option<u64>,
    #[serde(default)]
    s: Option<u64>,
    #[serde(default, borrow, deserialize_with = "deserialize_opt_cow_str")]
    t: Option<Cow<'a, str>>,
    #[serde(default, borrow)]
    d: Option<&'a RawValue>,
}

fn deserialize_opt_cow_str<'de, D>(deserializer: D) -> Result<Option<Cow<'de, str>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct OptCowStrVisitor;

    impl<'de> serde::de::Visitor<'de> for OptCowStrVisitor {
        type Value = Option<Cow<'de, str>>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a string or null")
        }

        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
        where
            D: serde::Deserializer<'de>,
        {
            deserializer.deserialize_str(self)
        }

        fn visit_borrowed_str<E>(self, v: &'de str) -> Result<Self::Value, E> {
            Ok(Some(Cow::Borrowed(v)))
        }

        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Some(Cow::Owned(v.to_owned())))
        }

        fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
            Ok(Some(Cow::Owned(v)))
        }
    }

    deserializer.deserialize_option(OptCowStrVisitor)
}

fn format_op_name(op: u64) -> Cow<'static, str> {
    match op {
        0 => Cow::Borrowed("OP_0"),
        1 => Cow::Borrowed("OP_1"),
        2 => Cow::Borrowed("OP_2"),
        3 => Cow::Borrowed("OP_3"),
        4 => Cow::Borrowed("OP_4"),
        6 => Cow::Borrowed("OP_6"),
        7 => Cow::Borrowed("OP_7"),
        8 => Cow::Borrowed("OP_8"),
        9 => Cow::Borrowed("OP_9"),
        10 => Cow::Borrowed("OP_10"),
        11 => Cow::Borrowed("OP_11"),
        other => Cow::Owned(format!("OP_{other}")),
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
