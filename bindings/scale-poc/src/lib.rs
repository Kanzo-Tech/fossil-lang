//! Proof of concept (E16): a graph past the engine's budget written as Apache GraphAr by tasks
//! that share nothing, so that Web Workers — one wasm instance each — run them side by side.
//!
//! - **Keys are a 64-bit hash of the subject** (xxh3), taken where the sources are read. Every
//!   spill after that carries integers: an edge is 16 bytes, not two IRIs. Partitions are equal
//!   ranges of the hash, so no sample is needed and they come out balanced.
//! - **Ids follow the hash**: a count per partition, exclusive prefix sums, `id = offset + rank`
//!   within the partition sorted by hash (GraphAr Spark's `IndexGenerator`). Two subjects with one
//!   hash are refused, not merged.
//! - **Edges** are scattered once by the destination's partition, resolved `dst → id` there and
//!   scattered by the source's, then resolved `src → id` and sorted: runs of `(src, dst)` whose
//!   src are one partition's ids.
//! - **The write is by ranges of vertex chunks**: a task takes the chunk-aligned ids
//!   `v0..v1`, the vertex runs and edge runs that overlap them, and writes those parts with
//!   graphar-parquet's `VertexWriter` and `EdgeWriter` over that range. Tasks never meet: the
//!   counts and the information files are written once, at the end.
//!
//! Every stage is a function of its inputs ([`Io::inputs`]) to its outputs ([`Io::append`],
//! [`Io::output`]). The page schedules them; [`tests`] runs the same plan in one thread.

use std::sync::{Arc, Mutex};

use arrow_array::builder::{StringBuilder, UInt32Builder, UInt64Builder};
use arrow_array::cast::AsArray;
use arrow_array::types::{Int64Type, UInt32Type, UInt64Type};
use arrow_array::{ArrayRef, Int64Array, RecordBatch, UInt32Array, UInt64Array};
use arrow_buffer::Buffer;
use arrow_ipc::CompressionType;
use arrow_ipc::reader::StreamDecoder;
use arrow_ipc::writer::{IpcWriteOptions, StreamWriter};
use arrow_schema::{DataType, Field, Schema, SchemaRef};
use arrow_select::concat::concat_batches;
use arrow_select::take::take_record_batch;
use graphar_info::{
    AdjListType, AdjacentList, Cardinality, DataType as Gar, EdgeInfo, FileType, GraphInfo,
    InfoVersion, Property, PropertyGroup, VertexInfo,
};
use graphar_parquet::{DST_INDEX_COL, EdgeWriter, Options, SRC_INDEX_COL, VertexWriter};
use object_store::memory::InMemory;
use object_store::path::Path;
use object_store::{ObjectStore, ObjectStoreExt};
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;

pub type Error = Box<dyn std::error::Error>;
type Result<T> = std::result::Result<T, Error>;

/// What a run is.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Params {
    pub n: u64,
    pub m: u64,
    /// Partitions of the hash.
    pub k: u64,
    pub vertex_chunk: u64,
    pub edge_chunk: u64,
    /// LZ4 on the spill.
    #[serde(default)]
    pub lz4: bool,
    /// E17: the IRIs that bound the K partitions of the vertices, in order. Empty, a partition is
    /// a range of the hash and the ids follow the hash (E16); given, a partition is a range of
    /// IRIs and the ids are the IRIs' lexicographic positions, HDT's.
    #[serde(default)]
    pub bounds: Vec<String>,
    /// Ids by IRI (E17), with `bounds`; by hash (E16) without.
    #[serde(default)]
    pub iri: bool,
    /// The `key` column written `DELTA_BYTE_ARRAY` (front coding), not dictionary-encoded.
    #[serde(default)]
    pub delta_keys: bool,
}

/// The partition of a subject: its IRI range when the run has bounds, else its hash range.
fn vpart(p: &Params, key: &str, h: u64) -> usize {
    if !p.iri {
        part(h, p.k)
    } else {
        p.bounds.partition_point(|b| b.as_str() <= key)
    }
}

/// S0 — the bounds of `k` IRI ranges, from a systematic sample of the vertex source: what a
/// reservoir over its first row groups would give.
pub fn s0_bounds(n: u64, k: u64) -> Vec<String> {
    let step = (n / 100_000).max(1);
    let mut sample: Vec<String> = (0..n).step_by(step as usize).map(key).collect();
    sample.sort_unstable();
    (1..k)
        .map(|i| sample[sample.len() * i as usize / k as usize].clone())
        .collect()
}

/// Where a stage reads and writes: the page's OPFS handles, or memory in the tests.
pub trait Io {
    /// The files of input group `g`, each one Arrow IPC stream.
    fn inputs(&mut self, g: u32) -> Vec<Vec<u8>>;
    /// Appends to output file `slot`.
    fn append(&mut self, slot: u32, bytes: &[u8]);
    /// A file of the graph.
    fn output(&mut self, path: &str, bytes: &[u8]);
}

// ---------------------------------------------------------------------------------------------
// The sources, generated: the IRIs of E13–E15 (`http://example.org/person/` || md5(i)), and the
// edges of E15.
// ---------------------------------------------------------------------------------------------

const BATCH: usize = 65_536;

fn key(i: u64) -> String {
    format!(
        "http://example.org/person/{:x}",
        md5::compute(i.to_string())
    )
}

fn edge(j: u64, n: u64) -> (u64, u64) {
    (
        (j.wrapping_mul(2_654_435_761) + 12_345) % n,
        (j.wrapping_mul(40_503) + 7) % n,
    )
}

/// The hash a subject is keyed by.
pub fn hash(s: &str) -> u64 {
    xxhash_rust::xxh3::xxh3_64(s.as_bytes())
}

/// The partition of a hash: `k` equal ranges.
fn part(h: u64, k: u64) -> usize {
    ((u128::from(h) * u128::from(k)) >> 64) as usize
}

fn slice(count: u64, w: u64, workers: u64) -> std::ops::Range<u64> {
    count * w / workers..count * (w + 1) / workers
}

fn mix(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

// ---------------------------------------------------------------------------------------------
// The spill: one Arrow IPC stream per output slot, flushed a MiB at a time.
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Buf(Arc<Mutex<Vec<u8>>>);
impl std::io::Write for Buf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

const FLUSH: usize = 1 << 20;

/// What a scatter may hold across its K slots, rows and spill buffers each: a slot's share
/// shrinks as K grows, so the memory of a scatter does not.
const ROUTED: usize = 64 << 20;

/// Rows a slot gathers before a batch, for rows of `row_bytes`.
fn slot_rows(k: usize, row_bytes: usize) -> usize {
    (ROUTED / k.max(1) / row_bytes).clamp(1024, BATCH)
}

struct Spill {
    schema: SchemaRef,
    options: IpcWriteOptions,
    writers: Vec<Option<(StreamWriter<Buf>, Buf)>>,
    bytes: u64,
    flush: usize,
}

impl Spill {
    fn new(schema: SchemaRef, slots: usize, lz4: bool) -> Result<Self> {
        let options = IpcWriteOptions::default()
            .try_with_compression(lz4.then_some(CompressionType::LZ4_FRAME))?;
        Ok(Self {
            schema,
            options,
            writers: (0..slots).map(|_| None).collect(),
            bytes: 0,
            flush: (ROUTED / slots.max(1)).clamp(64 << 10, FLUSH),
        })
    }

    fn write(&mut self, slot: usize, batch: &RecordBatch, io: &mut dyn Io) -> Result<()> {
        if batch.num_rows() == 0 {
            return Ok(());
        }
        if self.writers[slot].is_none() {
            let buf = Buf::default();
            let w = StreamWriter::try_new_with_options(
                buf.clone(),
                &self.schema,
                self.options.clone(),
            )?;
            self.writers[slot] = Some((w, buf));
        }
        let (w, buf) = self.writers[slot].as_mut().unwrap();
        w.write(batch)?;
        let mut v = buf.0.lock().unwrap();
        if v.len() >= self.flush {
            self.bytes += v.len() as u64;
            io.append(slot as u32, &v);
            v.clear();
        }
        Ok(())
    }

    fn finish(mut self, io: &mut dyn Io) -> Result<u64> {
        for (slot, w) in self.writers.iter_mut().enumerate() {
            if let Some((mut w, buf)) = w.take() {
                w.finish()?;
                let v = std::mem::take(&mut *buf.0.lock().unwrap());
                self.bytes += v.len() as u64;
                io.append(slot as u32, &v);
            }
        }
        Ok(self.bytes)
    }
}

/// Rows routed to K slots, a batch per slot once it holds [`BATCH`] rows.
struct Router<B> {
    builders: Vec<B>,
    rows: Vec<usize>,
    spill: Spill,
    limit: usize,
}

impl<B> Router<B> {
    fn flush_if(
        &mut self,
        slot: usize,
        io: &mut dyn Io,
        full: bool,
        build: impl Fn(&mut B) -> Vec<ArrayRef>,
    ) -> Result<()> {
        if self.rows[slot] == 0 || (full && self.rows[slot] < self.limit) {
            return Ok(());
        }
        let batch =
            RecordBatch::try_new(self.spill.schema.clone(), build(&mut self.builders[slot]))?;
        self.rows[slot] = 0;
        self.spill.write(slot, &batch, io)
    }
}

fn decode(bytes: Vec<u8>) -> Result<Vec<RecordBatch>> {
    let mut buffer = Buffer::from_vec(bytes);
    let mut decoder = StreamDecoder::new();
    let mut out = Vec::new();
    while !buffer.is_empty() {
        if let Some(b) = decoder.decode(&mut buffer)? {
            out.push(b);
        }
    }
    Ok(out)
}

fn read_all(io: &mut dyn Io, g: u32) -> Result<Vec<RecordBatch>> {
    let mut out = Vec::new();
    for file in io.inputs(g) {
        out.extend(decode(file)?);
    }
    Ok(out)
}

fn u64s(batches: &[RecordBatch], col: usize) -> Vec<u64> {
    let mut v = Vec::with_capacity(batches.iter().map(RecordBatch::num_rows).sum());
    for b in batches {
        v.extend_from_slice(b.column(col).as_primitive::<UInt64Type>().values());
    }
    v
}

fn schema(fields: &[(&str, DataType)]) -> SchemaRef {
    Arc::new(Schema::new(
        fields
            .iter()
            .map(|(n, t)| Field::new(*n, t.clone(), false))
            .collect::<Vec<_>>(),
    ))
}

fn vertex_schema() -> SchemaRef {
    schema(&[
        ("h", DataType::UInt64),
        ("key", DataType::Utf8),
        ("name", DataType::Utf8),
    ])
}

fn edge_schema() -> SchemaRef {
    schema(&[
        ("hs", DataType::UInt64),
        ("hd", DataType::UInt64),
        ("ps", DataType::UInt32),
    ])
}

/// A partition's map, input 0: its hashes, sorted, and the id of each.
fn map_of(io: &mut dyn Io) -> Result<(Vec<u64>, Vec<u64>)> {
    let batches = read_all(io, 0)?;
    Ok((u64s(&batches, 0), u64s(&batches, 1)))
}

fn pair_schema(a: &str, b: &str) -> SchemaRef {
    schema(&[(a, DataType::UInt64), (b, DataType::UInt64)])
}

// ---------------------------------------------------------------------------------------------
// The stages.
// ---------------------------------------------------------------------------------------------

/// S1 — worker `w` of `workers` reads its slice of the vertex source and scatters it by the
/// hash's partition: slot `b` is partition `b`. Answers the rows per partition.
pub fn s1_vertices(p: &Params, w: u64, workers: u64, io: &mut dyn Io) -> Result<(Vec<u64>, u64)> {
    let k = p.k as usize;
    let mut r = Router {
        builders: (0..k)
            .map(|_| {
                (
                    UInt64Builder::new(),
                    StringBuilder::new(),
                    StringBuilder::new(),
                )
            })
            .collect::<Vec<_>>(),
        rows: vec![0; k],
        spill: Spill::new(vertex_schema(), k, p.lz4)?,
        limit: slot_rows(k, 100),
    };
    let mut counts = vec![0u64; k];
    let build = |b: &mut (UInt64Builder, StringBuilder, StringBuilder)| -> Vec<ArrayRef> {
        vec![
            Arc::new(b.0.finish()),
            Arc::new(b.1.finish()),
            Arc::new(b.2.finish()),
        ]
    };
    for i in slice(p.n, w, workers) {
        let key = key(i);
        let h = hash(&key);
        let b = vpart(p, &key, h);
        let row = &mut r.builders[b];
        row.0.append_value(h);
        row.1.append_value(&key);
        row.2.append_value(format!("name {i}"));
        r.rows[b] += 1;
        counts[b] += 1;
        r.flush_if(b, io, true, build)?;
    }
    for b in 0..k {
        r.flush_if(b, io, false, build)?;
    }
    let bytes = r.spill.finish(io)?;
    Ok((counts, bytes))
}

/// S2 — partition `b` of the vertices sorted, by IRI with bounds and by hash without, and
/// numbered from `offset`: slot 0 the sorted rows, slot 1 the map `hash -> id` sorted by hash.
/// A hash twice in a partition is refused.
pub fn s2_number(p: &Params, offset: u64, io: &mut dyn Io) -> Result<(u64, u64)> {
    let batches = read_all(io, 0)?;
    let mut spill = Spill::new(vertex_schema(), 2, p.lz4)?;
    let mut map = Spill::new(pair_schema("h", "id"), 2, false)?;
    if batches.is_empty() {
        return Ok((0, 0));
    }
    let all = concat_batches(&vertex_schema(), &batches)?;
    drop(batches);
    let h = all.column(0).as_primitive::<UInt64Type>().values().to_vec();
    let keys = all.column(1).as_string::<i32>();
    let mut order: Vec<u32> = (0..h.len() as u32).collect();
    if !p.iri {
        order.sort_unstable_by_key(|&i| h[i as usize]);
    } else {
        order.sort_unstable_by(|&a, &b| keys.value(a as usize).cmp(keys.value(b as usize)));
    }
    // The map: each hash with its id, `offset` + its row in `order`, sorted by hash.
    let mut by_hash: Vec<(u64, u64, u32)> = order
        .iter()
        .enumerate()
        .map(|(r, &i)| (h[i as usize], offset + r as u64, i))
        .collect();
    by_hash.sort_unstable();
    for w in by_hash.windows(2) {
        if w[0].0 == w[1].0 {
            return Err(format!(
                "`{}` and `{}` hash alike: {:016x}",
                keys.value(w[0].2 as usize),
                keys.value(w[1].2 as usize),
                w[0].0
            )
            .into());
        }
    }
    for chunk in order.chunks(BATCH) {
        let rows = take_record_batch(&all, &UInt32Array::from(chunk.to_vec()))?;
        spill.write(0, &rows, io)?;
    }
    for chunk in by_hash.chunks(BATCH) {
        let hs = UInt64Array::from_iter_values(chunk.iter().map(|e| e.0));
        let ids = UInt64Array::from_iter_values(chunk.iter().map(|e| e.1));
        map.write(
            1,
            &RecordBatch::try_new(map.schema.clone(), vec![Arc::new(hs), Arc::new(ids)])?,
            io,
        )?;
    }
    let bytes = spill.finish(io)? + map.finish(io)?;
    Ok((all.num_rows() as u64, bytes))
}

/// S3 — worker `w` reads its slice of the edge source, hashes both ends, and scatters by the
/// destination's partition. Answers an order-free print of the edges by hash.
pub fn s3_edges(p: &Params, w: u64, workers: u64, io: &mut dyn Io) -> Result<(u64, u64)> {
    let k = p.k as usize;
    let mut r = Router {
        builders: (0..k)
            .map(|_| {
                (
                    UInt64Builder::new(),
                    UInt64Builder::new(),
                    UInt32Builder::new(),
                )
            })
            .collect::<Vec<_>>(),
        rows: vec![0; k],
        spill: Spill::new(edge_schema(), k, p.lz4)?,
        limit: slot_rows(k, 20),
    };
    let build = |b: &mut (UInt64Builder, UInt64Builder, UInt32Builder)| -> Vec<ArrayRef> {
        vec![
            Arc::new(b.0.finish()),
            Arc::new(b.1.finish()),
            Arc::new(b.2.finish()),
        ]
    };
    for j in slice(p.m, w, workers) {
        let (s, d) = edge(j, p.n);
        let (ks, kd) = (key(s), key(d));
        let (hs, hd) = (hash(&ks), hash(&kd));
        // Both ends' partitions are known here, where the IRIs are: what travels on is 20 bytes.
        let b = vpart(p, &kd, hd);
        r.builders[b].0.append_value(hs);
        r.builders[b].1.append_value(hd);
        r.builders[b].2.append_value(vpart(p, &ks, hs) as u32);
        r.rows[b] += 1;
        r.flush_if(b, io, true, build)?;
    }
    for b in 0..k {
        r.flush_if(b, io, false, build)?;
    }
    Ok((slice(p.m, w, workers).count() as u64, r.spill.finish(io)?))
}

/// S4 — destination partition `b`: input 0 its map, input 1 its edges. `dst -> id`, and the
/// result scattered by the source's partition. Answers the edges dropped (no such vertex).
pub fn s4_dst(p: &Params, io: &mut dyn Io) -> Result<(u64, u64)> {
    let k = p.k as usize;
    let (map, ids) = map_of(io)?;
    let edges = read_all(io, 1)?;
    let mut r = Router {
        builders: (0..k)
            .map(|_| (UInt64Builder::new(), UInt64Builder::new()))
            .collect::<Vec<_>>(),
        rows: vec![0; k],
        spill: Spill::new(pair_schema("hs", "dst"), k, p.lz4)?,
        limit: slot_rows(k, 16),
    };
    let build = |b: &mut (UInt64Builder, UInt64Builder)| -> Vec<ArrayRef> {
        vec![Arc::new(b.0.finish()), Arc::new(b.1.finish())]
    };
    let mut dropped = 0;
    for batch in &edges {
        let hs = batch.column(0).as_primitive::<UInt64Type>().values();
        let hd = batch.column(1).as_primitive::<UInt64Type>().values();
        let ps = batch.column(2).as_primitive::<UInt32Type>().values();
        for i in 0..batch.num_rows() {
            let Ok(rank) = map.binary_search(&hd[i]) else {
                dropped += 1;
                continue;
            };
            let b = ps[i] as usize;
            r.builders[b].0.append_value(hs[i]);
            r.builders[b].1.append_value(ids[rank]);
            r.rows[b] += 1;
            r.flush_if(b, io, true, build)?;
        }
    }
    for b in 0..k {
        r.flush_if(b, io, false, build)?;
    }
    Ok((dropped, r.spill.finish(io)?))
}

/// S5 — source partition `b`: input 0 its map, input 1 its edges. `src -> id`, sorted by
/// `(src, dst)`, slot 0. Answers the edges, those dropped, and an order-free print by id.
pub fn s5_src(p: &Params, io: &mut dyn Io) -> Result<(u64, u64, u64, u64)> {
    let (map, ids) = map_of(io)?;
    let edges = read_all(io, 1)?;
    let mut pairs: Vec<(u64, u64)> =
        Vec::with_capacity(edges.iter().map(RecordBatch::num_rows).sum());
    let mut dropped = 0;
    for batch in &edges {
        let hs = batch.column(0).as_primitive::<UInt64Type>().values();
        let dst = batch.column(1).as_primitive::<UInt64Type>().values();
        for i in 0..batch.num_rows() {
            match map.binary_search(&hs[i]) {
                Ok(rank) => pairs.push((ids[rank], dst[i])),
                Err(_) => dropped += 1,
            }
        }
    }
    drop(edges);
    pairs.sort_unstable();
    let out = schema(&[
        (SRC_INDEX_COL, DataType::Int64),
        (DST_INDEX_COL, DataType::Int64),
    ]);
    let mut spill = Spill::new(out.clone(), 1, p.lz4)?;
    let mut print = 0u64;
    for chunk in pairs.chunks(BATCH) {
        for &(s, d) in chunk {
            print = print.wrapping_add(mix((s << 32) ^ d));
        }
        let s = Int64Array::from_iter_values(chunk.iter().map(|e| e.0 as i64));
        let d = Int64Array::from_iter_values(chunk.iter().map(|e| e.1 as i64));
        spill.write(
            0,
            &RecordBatch::try_new(out.clone(), vec![Arc::new(s), Arc::new(d)])?,
            io,
        )?;
    }
    Ok((pairs.len() as u64, dropped, print, spill.finish(io)?))
}

/// The graph's information: one vertex type and one edge type.
pub fn infos(p: &Params) -> (VertexInfo, EdgeInfo, GraphInfo) {
    let prop = |name: &str, primary| Property {
        name: name.into(),
        data_type: Gar::String,
        is_primary: primary,
        is_nullable: false,
        cardinality: Cardinality::Single,
    };
    let vertex = VertexInfo {
        r#type: "person".into(),
        chunk_size: p.vertex_chunk,
        prefix: "vertex/person/".into(),
        labels: Vec::new(),
        property_groups: vec![PropertyGroup {
            properties: vec![prop("key", true), prop("name", false)],
            file_type: FileType::Parquet,
            prefix: "key_name/".into(),
        }],
        version: InfoVersion::default(),
    };
    let edge = EdgeInfo {
        src_type: "person".into(),
        edge_type: "knows".into(),
        dst_type: "person".into(),
        chunk_size: p.edge_chunk,
        src_chunk_size: p.vertex_chunk,
        dst_chunk_size: p.vertex_chunk,
        directed: true,
        prefix: "edge/person_knows_person/".into(),
        adj_lists: vec![AdjacentList {
            r#type: AdjListType::OrderedBySource,
            file_type: FileType::Parquet,
            prefix: "ordered_by_source/".into(),
        }],
        property_groups: Vec::new(),
        version: InfoVersion::default(),
    };
    let graph = GraphInfo {
        name: "scale".into(),
        prefix: None,
        vertices: vec![vertex.clone()],
        edges: vec![edge.clone()],
        labels: Vec::new(),
        version: InfoVersion::default(),
        extra_info: Vec::new(),
    };
    (vertex, edge, graph)
}

/// Every file the writers put, handed to the host.
fn drain(store: &InMemory, io: &mut dyn Io) -> Result<u64> {
    futures::executor::block_on(async {
        use futures::StreamExt;
        let listed: Vec<_> = store.list(None).collect().await;
        let mut bytes = 0;
        for meta in listed {
            let path = meta?.location;
            let b = store.get(&path).await?.bytes().await?;
            io.output(path.as_ref(), &b);
            bytes += b.len() as u64;
            store.delete(&path).await?;
        }
        Ok(bytes)
    })
}

/// S6 — the vertex ids `v0..v1`, chunk-aligned: input 0 the sorted vertex runs that overlap
/// them, input 1 the edge runs that do, in partition order, with `firsts[i]` the first id of
/// vertex run `i`. Writes those vertex chunks and those parts of the adjacency list.
pub fn s6_write(
    p: &Params,
    v0: u64,
    v1: u64,
    n: u64,
    firsts: &[u64],
    side: &str,
    io: &mut dyn Io,
) -> Result<(u64, u64, u64)> {
    let (vinfo, einfo, _) = infos(p);
    let mut options = Options::default();
    if p.delta_keys {
        let key = parquet::schema::types::ColumnPath::from("key");
        options.props = parquet::file::properties::WriterProperties::builder()
            .set_column_dictionary_enabled(key.clone(), false)
            .set_column_encoding(key, parquet::basic::Encoding::DELTA_BYTE_ARRAY)
            .build();
    }
    let store = InMemory::new();
    let root = Path::from("");
    let runs = io.inputs(0);
    let edges = io.inputs(1);
    let mut written = 0;
    let (vertices, count) = futures::executor::block_on(async {
        let mut vertices = 0;
        if side != "edges" {
            let mut vw = VertexWriter::new(&store, &root, &vinfo, v0 / p.vertex_chunk, &options)?;
            for (run, &first) in runs.into_iter().zip(firsts) {
                let mut id = first;
                for batch in decode(run)? {
                    let (lo, hi) = (id, id + batch.num_rows() as u64);
                    id = hi;
                    let (a, b) = (lo.max(v0), hi.min(v1));
                    if a >= b {
                        continue;
                    }
                    let rows = batch
                        .slice((a - lo) as usize, (b - a) as usize)
                        .project(&[1, 2])?;
                    vw.write(&rows).await?;
                }
            }
            vertices = vw.finish().await?;
        }
        if side == "vertices" {
            return Ok::<_, Error>((vertices, 0));
        }
        let mut ew = EdgeWriter::new(
            &store,
            &root,
            &einfo,
            AdjListType::OrderedBySource,
            v0..v1.min(n),
            &options,
        )?;
        for run in edges {
            for batch in decode(run)? {
                let src = batch.column(0).as_primitive::<Int64Type>().values();
                let a = src.partition_point(|&s| (s as u64) < v0);
                let b = src.partition_point(|&s| (s as u64) < v1);
                if a < b {
                    ew.write(&batch.slice(a, b - a)).await?;
                }
            }
        }
        let count = ew.finish().await?;
        Ok::<_, Error>((vertices, count))
    })?;
    written += drain(&store, io)?;
    Ok((vertices, count, written))
}

/// S7 — the counts and the information files, once every range is written.
pub fn s7_commit(p: &Params, n: u64, io: &mut dyn Io) -> Result<u64> {
    let (vinfo, einfo, ginfo) = infos(p);
    let store = InMemory::new();
    let root = Path::from("");
    futures::executor::block_on(async {
        graphar_parquet::write_vertex_count(&store, &root, &vinfo, n).await?;
        graphar_parquet::write_edge_vertex_count(
            &store,
            &root,
            &einfo,
            AdjListType::OrderedBySource,
            n,
        )
        .await?;
        graphar_parquet::write_info(&store, &root, &ginfo).await?;
        Ok::<_, Error>(())
    })?;
    drain(&store, io)
}

/// Seconds the sources of worker `w` take to generate and hash alone.
pub fn generate(p: &Params, w: u64, workers: u64) -> u64 {
    let mut x = 0u64;
    for i in slice(p.n, w, workers) {
        let key = key(i);
        x ^= hash(&key) ^ format!("name {i}").len() as u64;
    }
    for j in slice(p.m, w, workers) {
        let (s, d) = edge(j, p.n);
        x ^= hash(&key(s)) ^ hash(&key(d));
    }
    x
}

// ---------------------------------------------------------------------------------------------
// The worker's door: one call per task, IO through the four functions the worker defines.
// ---------------------------------------------------------------------------------------------

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = globalThis, js_name = poc_inputs)]
    fn js_inputs(g: u32) -> js_sys::Array;
    #[wasm_bindgen(js_namespace = globalThis, js_name = poc_append)]
    fn js_append(slot: u32, bytes: &[u8]);
    #[wasm_bindgen(js_namespace = globalThis, js_name = poc_output)]
    fn js_output(path: &str, bytes: &[u8]);
}

struct JsIo;
impl Io for JsIo {
    fn inputs(&mut self, g: u32) -> Vec<Vec<u8>> {
        js_inputs(g)
            .iter()
            .map(|a| js_sys::Uint8Array::new(&a).to_vec())
            .collect()
    }
    fn append(&mut self, slot: u32, bytes: &[u8]) {
        js_append(slot, bytes);
    }
    fn output(&mut self, path: &str, bytes: &[u8]) {
        js_output(path, bytes);
    }
}

#[derive(Deserialize)]
struct Task {
    p: Params,
    stage: String,
    #[serde(default)]
    w: u64,
    #[serde(default)]
    workers: u64,
    #[serde(default)]
    offset: u64,
    #[serde(default)]
    v0: u64,
    #[serde(default)]
    v1: u64,
    #[serde(default)]
    n: u64,
    #[serde(default)]
    firsts: Vec<u64>,
    #[serde(default)]
    side: String,
}

/// Runs one task; answers its result as JSON.
#[wasm_bindgen]
pub fn run_task(task: &str) -> std::result::Result<String, JsError> {
    console_error_panic_hook::set_once();
    let t: Task = serde_json::from_str(task).map_err(|e| JsError::new(&e.to_string()))?;
    let io = &mut JsIo;
    let p = &t.p;
    let r: Result<serde_json::Value> = (|| {
        Ok(match t.stage.as_str() {
            "s1" => {
                let (counts, bytes) = s1_vertices(p, t.w, t.workers, io)?;
                serde_json::json!({"counts": counts, "spilled": bytes})
            }
            "s2" => {
                let (rows, bytes) = s2_number(p, t.offset, io)?;
                serde_json::json!({"rows": rows, "spilled": bytes})
            }
            "s3" => {
                let (edges, bytes) = s3_edges(p, t.w, t.workers, io)?;
                serde_json::json!({"edges": edges, "spilled": bytes})
            }
            "s4" => {
                let (dropped, bytes) = s4_dst(p, io)?;
                serde_json::json!({"dropped": dropped, "spilled": bytes})
            }
            "s5" => {
                let (edges, dropped, print, bytes) = s5_src(p, io)?;
                serde_json::json!({"edges": edges, "dropped": dropped, "print": print.to_string(), "spilled": bytes})
            }
            "s6" => {
                let (v, e, bytes) = s6_write(p, t.v0, t.v1, t.n, &t.firsts, &t.side, io)?;
                serde_json::json!({"vertices": v, "edges": e, "written": bytes})
            }
            "s7" => {
                let bytes = s7_commit(p, t.n, io)?;
                serde_json::json!({"written": bytes})
            }
            "s0" => serde_json::json!({"bounds": s0_bounds(p.n, p.k)}),
            "gen" => serde_json::json!({"x": generate(p, t.w, t.workers).to_string()}),
            s => return Err(format!("no stage `{s}`").into()),
        })
    })();
    r.map(|v| v.to_string())
        .map_err(|e| JsError::new(&e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Files by name; a stage's slots and input groups name them.
    #[derive(Default)]
    struct Mem {
        files: HashMap<String, Vec<u8>>,
        groups: Vec<Vec<String>>,
        slots: Vec<String>,
        out: HashMap<String, Vec<u8>>,
    }
    impl Io for Mem {
        fn inputs(&mut self, g: u32) -> Vec<Vec<u8>> {
            self.groups[g as usize]
                .iter()
                .filter_map(|n| self.files.remove(n))
                .collect()
        }
        fn append(&mut self, slot: u32, bytes: &[u8]) {
            self.files
                .entry(self.slots[slot as usize].clone())
                .or_default()
                .extend_from_slice(bytes);
        }
        fn output(&mut self, path: &str, bytes: &[u8]) {
            self.out.insert(path.to_owned(), bytes.to_vec());
        }
    }
    impl Mem {
        fn task(&mut self, groups: Vec<Vec<String>>, slots: Vec<String>) -> &mut Self {
            self.groups = groups;
            self.slots = slots;
            self
        }
    }

    /// The plan the page runs, in one thread: the same stages, the same files.
    fn run(p: &Params, workers: u64) -> (HashMap<String, Vec<u8>>, u64) {
        let k = p.k;
        let mut io = Mem::default();
        let mut counts = vec![0u64; k as usize];
        for w in 0..workers {
            io.task(vec![], (0..k).map(|b| format!("v_{w}_{b}")).collect());
            let (c, _) = s1_vertices(p, w, workers, &mut io).unwrap();
            counts.iter_mut().zip(c).for_each(|(a, b)| *a += b);
        }
        let offsets: Vec<u64> = counts
            .iter()
            .scan(0, |a, &c| {
                let o = *a;
                *a += c;
                Some(o)
            })
            .collect();
        let n: u64 = counts.iter().sum();
        for b in 0..k {
            io.task(
                vec![(0..workers).map(|w| format!("v_{w}_{b}")).collect()],
                vec![format!("vs_{b}"), format!("m_{b}")],
            );
            assert_eq!(
                s2_number(p, offsets[b as usize], &mut io).unwrap().0,
                counts[b as usize]
            );
        }
        for w in 0..workers {
            io.task(vec![], (0..k).map(|b| format!("ed_{w}_{b}")).collect());
            s3_edges(p, w, workers, &mut io).unwrap();
        }
        // The maps are read twice: kept by copying.
        let maps: HashMap<String, Vec<u8>> = (0..k)
            .map(|b| (format!("m_{b}"), io.files[&format!("m_{b}")].clone()))
            .collect();
        for b in 0..k {
            io.task(
                vec![
                    vec![format!("m_{b}")],
                    (0..workers).map(|w| format!("ed_{w}_{b}")).collect(),
                ],
                (0..k).map(|c| format!("es_{b}_{c}")).collect(),
            );
            assert_eq!(s4_dst(p, &mut io).unwrap().0, 0);
        }
        io.files.extend(maps);
        let mut print = 0u64;
        for b in 0..k {
            io.task(
                vec![
                    vec![format!("m_{b}")],
                    (0..k).map(|c| format!("es_{c}_{b}")).collect(),
                ],
                vec![format!("er_{b}")],
            );
            print = print.wrapping_add(s5_src(p, &mut io).unwrap().2);
        }
        let span = p.vertex_chunk * 2;
        let mut v0 = 0;
        while v0 < n {
            let v1 = (v0 + span).min(n);
            let parts: Vec<u64> = (0..k)
                .filter(|&b| {
                    offsets[b as usize] < v1 && offsets[b as usize] + counts[b as usize] > v0
                })
                .collect();
            let firsts: Vec<u64> = parts.iter().map(|&b| offsets[b as usize]).collect();
            // A run read by two ranges is kept for the second.
            let groups = vec![
                parts.iter().map(|b| format!("vs_{b}")).collect::<Vec<_>>(),
                parts.iter().map(|b| format!("er_{b}")).collect(),
            ];
            let keep: Vec<(String, Vec<u8>)> = groups
                .concat()
                .into_iter()
                .map(|g| {
                    let f = io.files[&g].clone();
                    (g, f)
                })
                .collect();
            io.task(groups, vec![]);
            s6_write(p, v0, v1, n, &firsts, "", &mut io).unwrap();
            io.files.extend(keep);
            v0 = v1;
        }
        io.task(vec![], vec![]);
        s7_commit(p, n, &mut io).unwrap();
        (io.out, print)
    }

    fn params(k: u64, lz4: bool, iri: bool) -> Params {
        let n = 5_000;
        Params {
            n,
            m: 20_000,
            k,
            vertex_chunk: 512,
            edge_chunk: 2_048,
            lz4,
            bounds: if iri { s0_bounds(n, k) } else { Vec::new() },
            delta_keys: iri,
            iri,
        }
    }

    #[test]
    fn any_k_and_any_number_of_workers_write_the_same_graph() {
        for iri in [false, true] {
            any_k(iri);
        }
    }

    fn any_k(iri: bool) {
        let (one, print) = run(&params(1, false, iri), 1);
        for (k, workers, lz4) in [(3, 1, false), (7, 4, true), (16, 3, false)] {
            let (graph, p) = run(&params(k, lz4, iri), workers);
            assert_eq!(p, print, "k = {k}, workers = {workers}");
            let mut a: Vec<_> = graph.iter().collect();
            let mut b: Vec<_> = one.iter().collect();
            a.sort();
            b.sort();
            assert!(a == b, "k = {k}, workers = {workers}: the files differ");
        }
    }

    #[test]
    fn the_graph_is_the_sources() {
        for iri in [false, true] {
            graph_is_sources(iri);
        }
    }

    fn graph_is_sources(iri: bool) {
        use graphar_parquet::{read_adj_list_chunk, read_vertex_chunk};
        let p = params(5, false, iri);
        let (graph, _) = run(&p, 2);
        let store = InMemory::new();
        futures::executor::block_on(async {
            for (path, bytes) in &graph {
                store
                    .put(&Path::from(path.as_str()), bytes.clone().into())
                    .await
                    .unwrap();
            }
        });
        let (vinfo, einfo, _) = infos(&p);
        let root = Path::from("");
        let mut keys = Vec::new();
        for c in 0..p.n.div_ceil(p.vertex_chunk) {
            for b in futures::executor::block_on(read_vertex_chunk(
                &store,
                &root,
                &vinfo,
                &vinfo.property_groups[0],
                c,
            ))
            .unwrap()
            {
                keys.extend(
                    b.column_by_name("key")
                        .unwrap()
                        .as_string::<i32>()
                        .iter()
                        .map(|s| s.unwrap().to_owned()),
                );
            }
        }
        assert_eq!(keys.len() as u64, p.n);
        if iri {
            // HDT's ids: a subject's id is its position among the subjects in lexicographic order.
            assert!(
                keys.windows(2).all(|w| w[0] < w[1]),
                "the ids follow the IRIs"
            );
        }
        let mut written = Vec::new();
        let adj = &einfo.adj_lists[0];
        for part in 0..p.n.div_ceil(p.vertex_chunk) {
            for chunk in 0.. {
                let Ok(batches) = futures::executor::block_on(read_adj_list_chunk(
                    &store, &root, &einfo, adj, part, chunk,
                )) else {
                    break;
                };
                for b in batches {
                    let (s, d) = (
                        b.column(0).as_primitive::<Int64Type>(),
                        b.column(1).as_primitive::<Int64Type>(),
                    );
                    for i in 0..b.num_rows() {
                        written.push((
                            keys[s.value(i) as usize].clone(),
                            keys[d.value(i) as usize].clone(),
                        ));
                    }
                }
            }
        }
        let mut expected: Vec<(String, String)> = (0..p.m)
            .map(|j| {
                let (s, d) = edge(j, p.n);
                (key(s), key(d))
            })
            .collect();
        written.sort();
        expected.sort();
        assert_eq!(written, expected);
    }

    /// The subjects sorted, as a dictionary: HDT's Plain Front Coding (blocks of 16, each string
    /// after the first as a vbyte of the prefix it shares with the one before, its suffix and a
    /// NUL, plus a 4-byte pointer a block) beside the `key` column of the vertex chunks in
    /// Parquet, one row group per chunk of 2^20. `cargo test --release -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn dictionary_sizes() {
        use arrow_array::StringArray;
        use parquet::arrow::ArrowWriter;
        use parquet::basic::{Compression, Encoding, ZstdLevel};
        use parquet::file::properties::WriterProperties;
        let n: u64 = std::env::var("N")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(8_000_000);
        let mut keys: Vec<String> = (0..n).map(key).collect();
        keys.sort_unstable();
        let raw: usize = keys.iter().map(String::len).sum();
        let vbyte = |mut x: usize| {
            let mut b = 1;
            while x >= 128 {
                x >>= 7;
                b += 1;
            }
            b
        };
        let mut pfc = 0;
        for (i, k) in keys.iter().enumerate() {
            if i % 16 == 0 {
                pfc += k.len() + 1 + 4;
            } else {
                let prev = keys[i - 1].as_bytes();
                let shared = prev
                    .iter()
                    .zip(k.as_bytes())
                    .take_while(|(a, b)| a == b)
                    .count();
                pfc += vbyte(shared) + (k.len() - shared) + 1;
            }
        }
        let array: ArrayRef = Arc::new(StringArray::from_iter_values(keys.iter()));
        let batch = RecordBatch::try_from_iter([("key", array)]).unwrap();
        let mb = |b: usize| {
            format!(
                "{:.1} MB ({:.1} B/IRI)",
                b as f64 / 1e6,
                b as f64 / n as f64
            )
        };
        println!(
            "{n} IRIs, {:.1} B each; raw {}; HDT PFC {}",
            raw as f64 / n as f64,
            mb(raw),
            mb(pfc)
        );
        for (name, dict, enc) in [
            ("dictionary", true, None),
            ("plain", false, Some(Encoding::PLAIN)),
            ("delta_byte_array", false, Some(Encoding::DELTA_BYTE_ARRAY)),
        ] {
            for zstd in [false, true] {
                let mut b = WriterProperties::builder()
                    .set_max_row_group_row_count(Some(1 << 20))
                    .set_dictionary_enabled(dict)
                    .set_compression(if zstd {
                        Compression::ZSTD(ZstdLevel::try_new(3).unwrap())
                    } else {
                        Compression::UNCOMPRESSED
                    });
                if let Some(e) = enc {
                    b = b.set_encoding(e);
                }
                let mut w =
                    ArrowWriter::try_new(Vec::new(), batch.schema(), Some(b.build())).unwrap();
                w.write(&batch).unwrap();
                let bytes = w.into_inner().unwrap().len();
                println!(
                    "parquet {name}{}: {}",
                    if zstd { " + zstd" } else { "" },
                    mb(bytes)
                );
            }
        }
    }
}
