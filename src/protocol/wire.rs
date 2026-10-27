//! Handwritten wire subset; field numbers are documented in docs/PROTOCOL.md.
use prost::Message;
#[derive(Clone, PartialEq, Message)]
pub struct Offline {
    #[prost(int32, tag = "1")]
    pub version: i32,
    #[prost(message, tag = "2", optional)]
    pub v1: Option<OfflineV1>,
}
#[derive(Clone, PartialEq, Message)]
pub struct OfflineV1 {
    #[prost(int32, tag = "1")]
    pub kind: i32,
    #[prost(message, tag = "2", optional)]
    pub request: Option<ConnectionRequest>,
    #[prost(message, tag = "3", optional)]
    pub response: Option<ConnectionResponse>,
    #[prost(message, tag = "4", optional)]
    pub payload: Option<Payload>,
    #[prost(message, tag = "5", optional)]
    pub upgrade: Option<Upgrade>,
    #[prost(message, tag = "6", optional)]
    pub keep_alive: Option<KeepAlive>,
    #[prost(message, tag = "7", optional)]
    pub disconnection: Option<Disconnect>,
}
#[derive(Clone, PartialEq, Message)]
pub struct ConnectionRequest {
    #[prost(string, tag = "1")]
    pub endpoint_id: String,
    #[prost(string, tag = "2")]
    pub endpoint_name: String,
    #[prost(int32, tag = "4")]
    pub nonce: i32,
    #[prost(int32, tag = "5", repeated, packed = "false")]
    pub mediums: Vec<i32>,
    #[prost(bytes, tag = "6")]
    pub endpoint_info: Vec<u8>,
    #[prost(int32, tag = "8")]
    pub keep_alive_interval_millis: i32,
    #[prost(int32, tag = "9")]
    pub keep_alive_timeout_millis: i32,
}
#[derive(Clone, PartialEq, Message)]
pub struct ConnectionResponse {
    #[prost(int32, tag = "1", optional)]
    pub status: Option<i32>,
    #[prost(int32, tag = "3", optional)]
    pub response: Option<i32>,
}
#[derive(Clone, PartialEq, Message)]
pub struct Payload {
    #[prost(int32, tag = "1")]
    pub packet_type: i32,
    #[prost(message, tag = "2", optional)]
    pub header: Option<PayloadHeader>,
    #[prost(message, tag = "3", optional)]
    pub chunk: Option<Chunk>,
    #[prost(message, tag = "4", optional)]
    pub control: Option<Control>,
}
#[derive(Clone, PartialEq, Message)]
pub struct PayloadHeader {
    #[prost(int64, tag = "1")]
    pub id: i64,
    #[prost(int32, tag = "2")]
    pub kind: i32,
    #[prost(int64, tag = "3")]
    pub total_size: i64,
    #[prost(string, tag = "5", optional)]
    pub file_name: Option<String>,
}
#[derive(Clone, PartialEq, Message)]
pub struct Chunk {
    #[prost(int32, tag = "1")]
    pub flags: i32,
    #[prost(int64, tag = "2")]
    pub offset: i64,
    #[prost(bytes, tag = "3")]
    pub body: Vec<u8>,
}
#[derive(Clone, PartialEq, Message)]
pub struct Control {
    #[prost(int32, tag = "1")]
    pub event: i32,
    #[prost(int64, tag = "2")]
    pub offset: i64,
}
#[derive(Clone, PartialEq, Message)]
pub struct KeepAlive {
    #[prost(bool, tag = "1")]
    pub ack: bool,
    #[prost(uint32, tag = "2")]
    pub seq_num: u32,
}
#[derive(Clone, PartialEq, Message)]
pub struct Disconnect {
    #[prost(bool, tag = "1")]
    pub request_safe: bool,
    #[prost(bool, tag = "2")]
    pub ack_safe: bool,
}
#[derive(Clone, PartialEq, Message)]
pub struct Upgrade {
    #[prost(int32, tag = "1")]
    pub event: i32,
    #[prost(bytes, tag = "2", optional)]
    pub path: Option<Vec<u8>>,
}
#[derive(Clone, PartialEq, Message)]
pub struct Ukey {
    #[prost(int32, tag = "1")]
    pub kind: i32,
    #[prost(bytes, tag = "2")]
    pub data: Vec<u8>,
}
#[derive(Clone, PartialEq, Message)]
pub struct ClientInit {
    #[prost(int32, tag = "1")]
    pub version: i32,
    #[prost(bytes, tag = "2")]
    pub random: Vec<u8>,
    #[prost(message, tag = "3", repeated)]
    pub commitments: Vec<Commitment>,
    #[prost(string, tag = "4")]
    pub next_protocol: String,
}
#[derive(Clone, PartialEq, Message)]
pub struct Commitment {
    #[prost(int32, tag = "1")]
    pub cipher: i32,
    #[prost(bytes, tag = "2")]
    pub commitment: Vec<u8>,
}
#[derive(Clone, PartialEq, Message)]
pub struct ServerInit {
    #[prost(int32, tag = "1")]
    pub version: i32,
    #[prost(bytes, tag = "2")]
    pub random: Vec<u8>,
    #[prost(int32, tag = "3")]
    pub cipher: i32,
    #[prost(bytes, tag = "4")]
    pub public_key: Vec<u8>,
}
#[derive(Clone, PartialEq, Message)]
pub struct ClientFinish {
    #[prost(bytes, tag = "1")]
    pub public_key: Vec<u8>,
}
#[derive(Clone, PartialEq, Message)]
pub struct PublicKey {
    #[prost(int32, tag = "1")]
    pub kind: i32,
    #[prost(message, tag = "2", optional)]
    pub ec: Option<EcPoint>,
}
#[derive(Clone, PartialEq, Message)]
pub struct EcPoint {
    #[prost(bytes, tag = "1")]
    pub x: Vec<u8>,
    #[prost(bytes, tag = "2")]
    pub y: Vec<u8>,
}
#[derive(Clone, PartialEq, Message)]
pub struct SecureMessage {
    #[prost(bytes, tag = "1")]
    pub header_and_body: Vec<u8>,
    #[prost(bytes, tag = "2")]
    pub signature: Vec<u8>,
}
#[derive(Clone, PartialEq, Message)]
pub struct HeaderAndBody {
    #[prost(message, tag = "1", optional)]
    pub header: Option<Header>,
    #[prost(bytes, tag = "2")]
    pub body: Vec<u8>,
}
#[derive(Clone, PartialEq, Message)]
pub struct Header {
    #[prost(int32, tag = "1")]
    pub signature_scheme: i32,
    #[prost(int32, tag = "2")]
    pub encryption_scheme: i32,
    #[prost(bytes, tag = "3")]
    pub verification_key_id: Vec<u8>,
    #[prost(bytes, tag = "4")]
    pub decryption_key_id: Vec<u8>,
    #[prost(bytes, tag = "5")]
    pub iv: Vec<u8>,
    #[prost(bytes, tag = "6")]
    pub public_metadata: Vec<u8>,
    #[prost(uint32, tag = "7")]
    pub associated_data_length: u32,
}
#[derive(Clone, PartialEq, Message)]
pub struct GcmMetadata {
    #[prost(int32, tag = "1")]
    pub kind: i32,
    #[prost(int32, tag = "2")]
    pub version: i32,
}
#[derive(Clone, PartialEq, Message)]
pub struct D2D {
    #[prost(bytes, tag = "1")]
    pub message: Vec<u8>,
    #[prost(int32, tag = "2")]
    pub sequence: i32,
}
#[derive(Clone, PartialEq, Message)]
pub struct Share {
    #[prost(int32, tag = "1")]
    pub version: i32,
    #[prost(message, tag = "2", optional)]
    pub v1: Option<ShareV1>,
}
#[derive(Clone, PartialEq, Message)]
pub struct ShareV1 {
    #[prost(int32, tag = "1")]
    pub kind: i32,
    #[prost(message, tag = "2", optional)]
    pub introduction: Option<Introduction>,
    #[prost(message, tag = "3", optional)]
    pub response: Option<ShareResponse>,
    #[prost(message, tag = "4", optional)]
    pub paired_key: Option<PairedKey>,
    #[prost(message, tag = "5", optional)]
    pub paired_result: Option<PairedResult>,
}
#[derive(Clone, PartialEq, Message)]
pub struct Introduction {
    #[prost(message, tag = "1", repeated)]
    pub files: Vec<FileMetadata>,
    // Preserve unsupported attachment families so mixed offers are rejected,
    // rather than silently accepting only their file subset.
    #[prost(bytes, tag = "2", repeated)]
    pub texts: Vec<Vec<u8>>,
    #[prost(bytes, tag = "4", repeated)]
    pub credentials: Vec<Vec<u8>>,
    #[prost(bytes, tag = "5", repeated)]
    pub apps: Vec<Vec<u8>>,
    #[prost(bytes, tag = "7", repeated)]
    pub streams: Vec<Vec<u8>>,
    #[prost(bool, tag = "6")]
    pub start_transfer: bool,
}
#[derive(Clone, PartialEq, Message)]
pub struct FileMetadata {
    #[prost(string, tag = "1")]
    pub name: String,
    #[prost(int32, tag = "2")]
    pub kind: i32,
    #[prost(int64, tag = "3")]
    pub payload_id: i64,
    #[prost(int64, tag = "4")]
    pub size: i64,
    #[prost(string, tag = "5")]
    pub mime_type: String,
    #[prost(int64, tag = "6")]
    pub id: i64,
}
#[derive(Clone, PartialEq, Message)]
pub struct ShareResponse {
    #[prost(int32, tag = "1")]
    pub status: i32,
}
#[derive(Clone, PartialEq, Message)]
pub struct PairedKey {
    #[prost(bytes, tag = "1")]
    pub signed_data: Vec<u8>,
    #[prost(bytes, tag = "2")]
    pub secret_id_hash: Vec<u8>,
}
#[derive(Clone, PartialEq, Message)]
pub struct PairedResult {
    #[prost(int32, tag = "1")]
    pub status: i32,
}
