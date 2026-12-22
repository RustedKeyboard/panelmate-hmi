//! Pure-Rust EtherNet/IP -> ControlLogix 1756-DHRIO -> DH+ -> PLC-5 / SLC 500 driver.
//!
//! Implements:
//! - EtherNet/IP TCP session encapsulation (`RegisterSession` 0x0065, `SendRRData` 0x006F,
//!   `SendUnitData` 0x0070)
//! - CIP `ForwardOpen` (0x54) routed through ControlLogix backplane (`0x01, <slot>`) and
//!   1756-DHRIO Channel A (`0x02`) / Channel B (`0x03`) to DH+ station `0..63`
//! - Native **PLC-5 PCCC** Typed Read (`0x0F/0x68`), atomic Read-Modify-Write bit write (`0x0F/0x26`),
//!   and Word Range Write (`0x0F/0x00`) supporting **PLC-5 files 0..999**
//! - Native **SLC 500 PCCC** Protected Typed Logical Read (`0x0F/0xA2`), Write (`0x0F/0xAA`),
//!   and Masked Bit Write (`0x0F/0xAB`)
//! - Strict hardware-safe `read_only` enforcement blocking all PLC writes at the driver layer

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use crate::config::DHPlusDriverConfig;
use crate::drivers::{
    normalize_shorthand_bit_address, resolve_dhrio_routes, split_plc_alias, PlcDriver,
    ResolvedDhrioRoute, RouteTestResult,
};
use crate::json::JsonValue;

// EtherNet/IP commands
const EIP_REGISTER_SESSION: u16 = 0x0065;
const EIP_UNREGISTER_SESSION: u16 = 0x0066;
const EIP_SEND_RR_DATA: u16 = 0x006F;
const EIP_SEND_UNIT_DATA: u16 = 0x0070;

// CIP services & PCCC commands
const CIP_FORWARD_OPEN: u8 = 0x54;
const CIP_FORWARD_CLOSE: u8 = 0x4E;
const CIP_EXECUTE_PCCC: u8 = 0x4B;

const PCCC_CMD_EXT: u8 = 0x0F;
const PLC5_FNC_WORD_RANGE_WRITE: u8 = 0x00;
const PLC5_FNC_RMW: u8 = 0x26;
const PLC5_FNC_TYPED_READ: u8 = 0x68;
const SLC_FNC_TYPED_READ: u8 = 0xA2;
const SLC_FNC_TYPED_WRITE: u8 = 0xAA;
const SLC_FNC_TYPED_WRITE_MASK: u8 = 0xAB;

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedPlcAddress {
    pub file_type: char, // N, B, F, S, T, C, R, I, O
    pub file_number: u16,
    pub element: u16,
    pub sub_element: Option<u16>,
    pub bit: Option<u8>,
    pub normalized: String,
}

/// Parse a canonical PLC-5 / SLC 500 address into numeric file, element, sub-element, and bit.
pub fn parse_plc_address(raw: &str) -> Result<ParsedPlcAddress, String> {
    let norm = normalize_shorthand_bit_address(raw);
    let bytes = norm.as_bytes();
    if bytes.is_empty() {
        return Err("Empty PLC address".to_string());
    }
    let ftype = bytes[0] as char;
    if !matches!(ftype, 'N' | 'B' | 'F' | 'S' | 'T' | 'C' | 'R' | 'I' | 'O') {
        return Err(format!("Unsupported PLC address file type in '{}'", raw));
    }
    let colon = norm
        .find(':')
        .ok_or_else(|| format!("Missing ':' in PLC address '{}'", raw))?;
    let file_part = &norm[1..colon];
    let file_number: u16 = if file_part.is_empty() {
        match ftype {
            'O' => 0,
            'I' => 1,
            'S' => 2,
            _ => return Err(format!("Missing file number in PLC address '{}'", raw)),
        }
    } else {
        file_part
            .parse::<u16>()
            .map_err(|_| format!("Invalid file number '{}' in '{}'", file_part, raw))?
    };
    if file_number > 999 {
        return Err(format!(
            "PLC-5 file number out of range (0..999): {} in '{}'",
            file_number, raw
        ));
    }

    let after_colon = &norm[colon + 1..];
    let elem_end = after_colon
        .bytes()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if elem_end == 0 {
        return Err(format!("Missing element index in PLC address '{}'", raw));
    }
    let element = after_colon[..elem_end]
        .parse::<u16>()
        .map_err(|_| format!("Invalid element number in '{}'", raw))?;
    let rest = &after_colon[elem_end..];

    let mut sub_element: Option<u16> = None;
    let mut bit: Option<u8> = None;

    if let Some(bit_str) = rest.strip_prefix('/') {
        let b = bit_str
            .parse::<u8>()
            .map_err(|_| format!("Invalid bit index '{}' in '{}'", bit_str, raw))?;
        if b > 15 {
            return Err(format!("Bit index out of range (0..15): {} in '{}'", b, raw));
        }
        bit = Some(b);
    } else if let Some(field) = rest.strip_prefix('.') {
        match (ftype, field) {
            ('T' | 'C', "PRE") => sub_element = Some(1),
            ('T' | 'C', "ACC") => sub_element = Some(2),
            ('T', "EN") => { sub_element = Some(0); bit = Some(15); }
            ('T', "TT") => { sub_element = Some(0); bit = Some(14); }
            ('T', "DN") => { sub_element = Some(0); bit = Some(13); }
            ('C', "CU") => { sub_element = Some(0); bit = Some(15); }
            ('C', "CD") => { sub_element = Some(0); bit = Some(14); }
            ('C', "DN") => { sub_element = Some(0); bit = Some(13); }
            ('C', "OV") => { sub_element = Some(0); bit = Some(12); }
            ('C', "UN") => { sub_element = Some(0); bit = Some(11); }
            _ => return Err(format!("Unsupported field '.{}' in '{}'", field, raw)),
        }
    } else if !rest.is_empty() {
        return Err(format!("Unexpected suffix '{}' in PLC address '{}'", rest, raw));
    }

    Ok(ParsedPlcAddress {
        file_type: ftype,
        file_number,
        element,
        sub_element,
        bit,
        normalized: norm,
    })
}

fn encode_pccc_level(out: &mut Vec<u8>, value: u16) {
    if value < 255 {
        out.push(value as u8);
    } else {
        out.push(0xFF);
        out.extend_from_slice(&value.to_le_bytes());
    }
}

/// Encode Rockwell DF1/PCCC PLC-5 Logical Binary Address (supports files 0..999).
pub fn encode_plc5_logical_address(
    file_num: u16,
    elem_num: u16,
    sub_elem: Option<u16>,
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(10);
    if let Some(sub) = sub_elem {
        buf.push(0x0F); // Section(0) + File + Element + Sub-element
        buf.push(0x00);
        encode_pccc_level(&mut buf, file_num);
        encode_pccc_level(&mut buf, elem_num);
        encode_pccc_level(&mut buf, sub);
    } else {
        buf.push(0x07); // Section(0) + File + Element
        buf.push(0x00);
        encode_pccc_level(&mut buf, file_num);
        encode_pccc_level(&mut buf, elem_num);
    }
    buf
}

fn slc_file_type_byte(ftype: char) -> Result<u8, String> {
    match ftype {
        'O' => Ok(0x8B),
        'I' => Ok(0x8C),
        'S' => Ok(0x84),
        'B' => Ok(0x85),
        'T' => Ok(0x86),
        'C' => Ok(0x87),
        'R' => Ok(0x88),
        'N' => Ok(0x89),
        'F' => Ok(0x8A),
        _ => Err(format!("Unsupported SLC file type '{}'", ftype)),
    }
}

static NEXT_CONN_SERIAL: std::sync::atomic::AtomicU16 =
    std::sync::atomic::AtomicU16::new(0x1357);

struct DhrioSession {
    stream: TcpStream,
    session_handle: u32,
    ot_conn_id: u32,
    conn_serial: u16,
    seq_count: u16,
    tns: u16,
    route: ResolvedDhrioRoute,
}

impl DhrioSession {
    fn connect(route: &ResolvedDhrioRoute, timeout: Duration) -> Result<Self, String> {
        let addr_str = format!("{}:{}", route.gateway_ip, route.gateway_port);
        let sock_addr: SocketAddr = addr_str
            .to_socket_addrs()
            .map_err(|e| format!("Failed to resolve {}: {}", addr_str, e))?
            .next()
            .ok_or_else(|| format!("No socket address resolved for {}", addr_str))?;

        let mut stream = TcpStream::connect_timeout(&sock_addr, timeout)
            .map_err(|e| format!("TCP connect to {} failed: {}", addr_str, e))?;
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));
        let _ = stream.set_nodelay(true);

        // 1. EtherNet/IP RegisterSession
        let reg_payload = [0x01u8, 0x00, 0x00, 0x00]; // Protocol version 1, options 0
        let (cmd, session_handle, status, _resp) =
            eip_exchange(&mut stream, EIP_REGISTER_SESSION, 0, &reg_payload)?;
        if cmd != EIP_REGISTER_SESSION || status != 0 || session_handle == 0 {
            return Err(format!(
                "EtherNet/IP RegisterSession rejected (cmd=0x{:04X}, status=0x{:08X})",
                cmd, status
            ));
        }

        // 2. CIP ForwardOpen to 1756-DHRIO -> DH+ node
        let conn_serial: u16 = NEXT_CONN_SERIAL
            .fetch_add(1, Ordering::Relaxed)
            .max(1);
        let cip_fo = build_dhrio_forward_open(route, conn_serial);
        let rr_payload = wrap_send_rr_data(&cip_fo);
        let (_cmd, _sh, rr_status, rr_resp) =
            eip_exchange(&mut stream, EIP_SEND_RR_DATA, session_handle, &rr_payload)?;
        if rr_status != 0 {
            let _ = eip_send_only(&mut stream, EIP_UNREGISTER_SESSION, session_handle, &[]);
            return Err(format!(
                "ForwardOpen EIP SendRRData failed with status 0x{:08X}",
                rr_status
            ));
        }
        let cip_reply = extract_unconnected_cip_reply(&rr_resp)?;
        if cip_reply.len() < 12 || cip_reply[0] != (CIP_FORWARD_OPEN | 0x80) || cip_reply[2] != 0 {
            let gen_err = cip_reply.get(2).copied().unwrap_or(0xFF);
            let _ = eip_send_only(&mut stream, EIP_UNREGISTER_SESSION, session_handle, &[]);
            return Err(format!(
                "1756-DHRIO ForwardOpen rejected for {} (CIP status=0x{:02X})",
                route.display_path, gen_err
            ));
        }
        let ot_conn_id = u32::from_le_bytes([cip_reply[4], cip_reply[5], cip_reply[6], cip_reply[7]]);

        Ok(Self {
            stream,
            session_handle,
            ot_conn_id,
            conn_serial,
            seq_count: 1,
            tns: 1,
            route: route.clone(),
        })
    }

    fn execute_pccc(&mut self, pccc_cmd: u8, fnc: u8, body: &[u8]) -> Result<Vec<u8>, String> {
        self.seq_count = self.seq_count.wrapping_add(1).max(1);
        self.tns = self.tns.wrapping_add(1).max(1);

        // CIP Execute PCCC (service 0x4B) to PCCC Object (class 0x67, instance 1)
        let mut cip = Vec::with_capacity(24 + body.len());
        cip.push(CIP_EXECUTE_PCCC);
        cip.push(0x02); // path size in words
        cip.extend_from_slice(&[0x20, 0x67, 0x24, 0x01]);
        // Requestor ID: length=7, vendor=0x0001, serial=0x12345678
        cip.push(0x07);
        cip.extend_from_slice(&[0x01, 0x00]);
        cip.extend_from_slice(&[0x78, 0x56, 0x34, 0x12]);
        // PCCC header: CMD, STS=0, TNS(u16 LE), FNC
        cip.push(pccc_cmd);
        cip.push(0x00);
        cip.extend_from_slice(&self.tns.to_le_bytes());
        cip.push(fnc);
        cip.extend_from_slice(body);

        let unit_payload = wrap_send_unit_data(self.ot_conn_id, self.seq_count, &cip);
        let (_cmd, _sh, status, resp) =
            eip_exchange(&mut self.stream, EIP_SEND_UNIT_DATA, self.session_handle, &unit_payload)?;
        if status != 0 {
            return Err(format!("SendUnitData failed with EIP status 0x{:08X}", status));
        }

        let cip_reply = extract_connected_cip_reply(&resp)?;
        if cip_reply.len() < 4 {
            return Err("Short CIP PCCC reply".to_string());
        }
        if cip_reply[2] != 0 {
            return Err(format!(
                "CIP Execute PCCC error (general status=0x{:02X})",
                cip_reply[2]
            ));
        }
        // Skip CIP reply header (4 + add_status_words*2) + requestor ID (length includes itself: 1 + 2 vendor + 4 serial = 7)
        let add_words = cip_reply[3] as usize;
        let req_len_pos = 4 + add_words * 2;
        if cip_reply.len() <= req_len_pos {
            return Err("Truncated CIP PCCC reply before requestor ID".to_string());
        }
        let req_len = cip_reply[req_len_pos] as usize;
        let pccc_start = req_len_pos + req_len;
        if cip_reply.len() < pccc_start + 4 {
            return Err("Truncated PCCC reply header".to_string());
        }
        let pccc = &cip_reply[pccc_start..];
        let pccc_sts = pccc[1];
        if pccc_sts != 0 {
            let ext_sts = if pccc_sts == 0xF0 {
                pccc.get(4).copied().unwrap_or(0)
            } else {
                0
            };
            return Err(format!(
                "PCCC error status=0x{:02X} (ext=0x{:02X})",
                pccc_sts, ext_sts
            ));
        }
        Ok(pccc[4..].to_vec())
    }

    fn read_tag(&mut self, plc_type: &str, parsed: &ParsedPlcAddress) -> Result<JsonValue, String> {
        if plc_type == "plc5" {
            self.read_plc5(parsed)
        } else {
            self.read_slc(parsed)
        }
    }

    fn read_plc5(&mut self, parsed: &ParsedPlcAddress) -> Result<JsonValue, String> {
        let mut body = Vec::new();
        body.extend_from_slice(&0u16.to_le_bytes()); // packet offset
        body.extend_from_slice(&1u16.to_le_bytes()); // total transaction elements
        body.extend_from_slice(&encode_plc5_logical_address(
            parsed.file_number,
            parsed.element,
            parsed.sub_element,
        ));
        body.extend_from_slice(&1u16.to_le_bytes()); // read 1 element

        let data = self.execute_pccc(PCCC_CMD_EXT, PLC5_FNC_TYPED_READ, &body)?;
        let raw_bytes = decode_plc5_typed_data(&data)?;
        decode_value_from_bytes(parsed, &raw_bytes)
    }

    fn read_slc(&mut self, parsed: &ParsedPlcAddress) -> Result<JsonValue, String> {
        let ft_byte = slc_file_type_byte(parsed.file_type)?;
        let byte_size: u8 = if parsed.file_type == 'F' { 4 } else { 2 };
        let sub_elem: u8 = parsed.sub_element.unwrap_or(0) as u8;
        let mut body = vec![byte_size];
        encode_pccc_level(&mut body, parsed.file_number);
        body.push(ft_byte);
        encode_pccc_level(&mut body, parsed.element);
        body.push(sub_elem);

        let data = self.execute_pccc(PCCC_CMD_EXT, SLC_FNC_TYPED_READ, &body)?;
        decode_value_from_bytes(parsed, &data)
    }

    fn write_tag(
        &mut self,
        plc_type: &str,
        parsed: &ParsedPlcAddress,
        value: &JsonValue,
    ) -> Result<bool, String> {
        if plc_type == "plc5" {
            self.write_plc5(parsed, value)
        } else {
            self.write_slc(parsed, value)
        }
    }

    fn write_plc5(&mut self, parsed: &ParsedPlcAddress, value: &JsonValue) -> Result<bool, String> {
        let addr_bytes = encode_plc5_logical_address(
            parsed.file_number,
            parsed.element,
            parsed.sub_element,
        );
        if let Some(bit) = parsed.bit {
            let bit_mask: u16 = 1u16 << bit;
            let or_mask: u16 = if value.is_truthy() { bit_mask } else { 0 };
            let and_mask: u16 = !bit_mask;
            let mut body = addr_bytes;
            body.extend_from_slice(&and_mask.to_le_bytes());
            body.extend_from_slice(&or_mask.to_le_bytes());
            self.execute_pccc(PCCC_CMD_EXT, PLC5_FNC_RMW, &body)?;
            return Ok(true);
        }

        let mut body = Vec::new();
        body.extend_from_slice(&0u16.to_le_bytes()); // offset
        body.extend_from_slice(&addr_bytes);
        if parsed.file_type == 'F' {
            let f = value.as_f64().unwrap_or(0.0) as f32;
            body.extend_from_slice(&f.to_le_bytes());
        } else {
            let n = value.as_i64().unwrap_or(0) as i16;
            body.extend_from_slice(&n.to_le_bytes());
        }
        self.execute_pccc(PCCC_CMD_EXT, PLC5_FNC_WORD_RANGE_WRITE, &body)?;
        Ok(true)
    }

    fn write_slc(&mut self, parsed: &ParsedPlcAddress, value: &JsonValue) -> Result<bool, String> {
        let ft_byte = slc_file_type_byte(parsed.file_type)?;
        let sub_elem: u8 = parsed.sub_element.unwrap_or(0) as u8;
        if let Some(bit) = parsed.bit {
            let mask: u16 = 1u16 << bit;
            let val_word: u16 = if value.is_truthy() { mask } else { 0 };
            let mut body = vec![2u8];
            encode_pccc_level(&mut body, parsed.file_number);
            body.push(ft_byte);
            encode_pccc_level(&mut body, parsed.element);
            body.push(sub_elem);
            body.extend_from_slice(&mask.to_le_bytes());
            body.extend_from_slice(&val_word.to_le_bytes());
            self.execute_pccc(PCCC_CMD_EXT, SLC_FNC_TYPED_WRITE_MASK, &body)?;
            return Ok(true);
        }

        let byte_size: u8 = if parsed.file_type == 'F' { 4 } else { 2 };
        let mut body = vec![byte_size];
        encode_pccc_level(&mut body, parsed.file_number);
        body.push(ft_byte);
        encode_pccc_level(&mut body, parsed.element);
        body.push(sub_elem);
        if parsed.file_type == 'F' {
            let f = value.as_f64().unwrap_or(0.0) as f32;
            body.extend_from_slice(&f.to_le_bytes());
        } else {
            let n = value.as_i64().unwrap_or(0) as i16;
            body.extend_from_slice(&n.to_le_bytes());
        }
        self.execute_pccc(PCCC_CMD_EXT, SLC_FNC_TYPED_WRITE, &body)?;
        Ok(true)
    }

    /// Perform a read-only PCCC diagnostic probe using `override_addr`, the route's
    /// configured `probe_address`, or `"S2:0"` as fallback. Never writes to the PLC.
    fn probe_read(
        &mut self,
        route: &ResolvedDhrioRoute,
        override_addr: Option<&str>,
    ) -> Result<(String, JsonValue), String> {
        let probe_addr = override_addr
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                route
                    .probe_address
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("S2:0");
        let parsed = parse_plc_address(probe_addr)?;
        let val = self.read_tag(&route.plc_type, &parsed)?;
        Ok((parsed.normalized, val))
    }

    fn close(mut self) {
        // Bound shutdown I/O so closing a broken socket never blocks indefinitely.
        let shutdown_timeout = Duration::from_millis(500);
        let _ = self.stream.set_read_timeout(Some(shutdown_timeout));
        let _ = self.stream.set_write_timeout(Some(shutdown_timeout));

        // 1. CIP ForwardClose to release the Class 3 connection on the 1756-DHRIO bridge.
        let cip_fc = build_dhrio_forward_close(&self.route, self.conn_serial);
        let rr_payload = wrap_send_rr_data(&cip_fc);
        let _ = eip_exchange(
            &mut self.stream,
            EIP_SEND_RR_DATA,
            self.session_handle,
            &rr_payload,
        );

        // 2. EtherNet/IP UnregisterSession.
        let _ = eip_send_only(&mut self.stream, EIP_UNREGISTER_SESSION, self.session_handle, &[]);
    }
}

/// Standalone read-only PCCC route diagnostic probe: performs RegisterSession + ForwardOpen,
/// executes a single PCCC read (`probe_address` / `route.probe_address` / `"S2:0"`), and
/// cleanly closes with CIP ForwardClose + UnregisterSession.
#[allow(dead_code)]
pub fn probe_route_pccc(
    route: &ResolvedDhrioRoute,
    timeout: Duration,
    probe_address: Option<&str>,
) -> Result<(String, JsonValue), String> {
    let mut sess = DhrioSession::connect(route, timeout)?;
    let res = sess.probe_read(route, probe_address);
    sess.close();
    res
}

/// Strip PLC-5 PCCC Typed Read descriptor header to get raw element value bytes.
fn decode_plc5_typed_data(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < 3 {
        return Err("Short PLC-5 typed read data".to_string());
    }
    let first = data[0];
    let size_code = first & 0x07;
    let type_code = (first >> 4) & 0x07;
    let mut offset = 1usize;
    if type_code == 0x07 {
        offset += 1;
    }
    if size_code == 0x07 {
        offset += 1;
    }
    if offset >= data.len() {
        return Err("Malformed PLC-5 typed read descriptor".to_string());
    }
    Ok(data[offset..].to_vec())
}

fn decode_value_from_bytes(parsed: &ParsedPlcAddress, raw: &[u8]) -> Result<JsonValue, String> {
    if parsed.file_type == 'F' {
        if raw.len() < 4 {
            return Err(format!("Expected 4 float bytes for {}", parsed.normalized));
        }
        let val = f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
        return Ok(JsonValue::Float(val as f64));
    }
    if raw.len() < 2 {
        return Err(format!("Expected 2 word bytes for {}", parsed.normalized));
    }
    let word_u16 = u16::from_le_bytes([raw[0], raw[1]]);
    if let Some(bit) = parsed.bit {
        return Ok(JsonValue::Int(((word_u16 >> bit) & 1) as i64));
    }
    Ok(JsonValue::Int((word_u16 as i16) as i64))
}

fn build_dhrio_connection_path(route: &ResolvedDhrioRoute) -> Vec<u8> {
    // Route path: Backplane (0x01) -> DHRIO slot, DHRIO Channel (0x02=A / 0x03=B) -> DH+ Node,
    // Class 0x02 (Message Router), Instance 0x01
    let mut path = vec![
        0x01,
        route.dhrio_slot,
        route.channel_port,
        route.dhplus_node_dec,
        0x20,
        0x02,
        0x24,
        0x01,
    ];
    if path.len() % 2 == 1 {
        path.push(0x00);
    }
    path
}

fn build_dhrio_forward_open(route: &ResolvedDhrioRoute, conn_serial: u16) -> Vec<u8> {
    let path = build_dhrio_connection_path(route);
    let path_words = (path.len() / 2) as u8;

    let mut cip = Vec::with_capacity(48 + path.len());
    // ForwardOpen to Connection Manager (Class 0x06, Instance 0x01)
    cip.push(CIP_FORWARD_OPEN);
    cip.push(0x02);
    cip.extend_from_slice(&[0x20, 0x06, 0x24, 0x01]);
    // Priority/Time_tick (0x0A), Time-out_ticks (0x0E)
    cip.push(0x0A);
    cip.push(0x0E);
    // O->T Network Connection ID (0 = target chooses), T->O Network Connection ID
    cip.extend_from_slice(&0u32.to_le_bytes());
    cip.extend_from_slice(&0x2000_0001u32.to_le_bytes());
    // Connection Serial Number, Originator Vendor ID, Originator Serial Number
    cip.extend_from_slice(&conn_serial.to_le_bytes());
    cip.extend_from_slice(&0x0001u16.to_le_bytes());
    cip.extend_from_slice(&0x1234_5678u32.to_le_bytes());
    // Timeout multiplier (1), 3 reserved bytes
    cip.extend_from_slice(&[0x01, 0x00, 0x00, 0x00]);
    // O->T RPI (2_000_000 us), O->T params (0x43F4: point-to-point, low prio, 500 bytes)
    cip.extend_from_slice(&2_000_000u32.to_le_bytes());
    cip.extend_from_slice(&0x43F4u16.to_le_bytes());
    // T->O RPI (2_000_000 us), T->O params (0x43F4)
    cip.extend_from_slice(&2_000_000u32.to_le_bytes());
    cip.extend_from_slice(&0x43F4u16.to_le_bytes());
    // Transport type/trigger (0xA3 = Class 3 server)
    cip.push(0xA3);
    cip.push(path_words);
    cip.extend_from_slice(&path);
    cip
}

fn build_dhrio_forward_close(route: &ResolvedDhrioRoute, conn_serial: u16) -> Vec<u8> {
    let path = build_dhrio_connection_path(route);
    let path_words = (path.len() / 2) as u8;

    let mut cip = Vec::with_capacity(20 + path.len());
    // ForwardClose to Connection Manager (Class 0x06, Instance 0x01)
    cip.push(CIP_FORWARD_CLOSE);
    cip.push(0x02);
    cip.extend_from_slice(&[0x20, 0x06, 0x24, 0x01]);
    // Priority/Time_tick (0x0A), Time-out_ticks (0x0E)
    cip.push(0x0A);
    cip.push(0x0E);
    // Connection Serial Number, Originator Vendor ID, Originator Serial Number (must match ForwardOpen)
    cip.extend_from_slice(&conn_serial.to_le_bytes());
    cip.extend_from_slice(&0x0001u16.to_le_bytes());
    cip.extend_from_slice(&0x1234_5678u32.to_le_bytes());
    // Connection Path Size (16-bit words) + Reserved byte (0x00) + Connection Path
    cip.push(path_words);
    cip.push(0x00);
    cip.extend_from_slice(&path);
    cip
}

fn wrap_send_rr_data(cip: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(16 + cip.len());
    buf.extend_from_slice(&0u32.to_le_bytes()); // Interface handle = CIP (0)
    buf.extend_from_slice(&10u16.to_le_bytes()); // Timeout = 10s
    buf.extend_from_slice(&2u16.to_le_bytes()); // Item count = 2
    // Item 1: Null Address Item (0x0000, len 0)
    buf.extend_from_slice(&0x0000u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    // Item 2: Unconnected Data Item (0x00B2)
    buf.extend_from_slice(&0x00B2u16.to_le_bytes());
    buf.extend_from_slice(&(cip.len() as u16).to_le_bytes());
    buf.extend_from_slice(cip);
    buf
}

fn wrap_send_unit_data(ot_conn_id: u32, seq_count: u16, cip: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(24 + cip.len());
    buf.extend_from_slice(&0u32.to_le_bytes()); // Interface handle = CIP
    buf.extend_from_slice(&0u16.to_le_bytes()); // Timeout
    buf.extend_from_slice(&2u16.to_le_bytes()); // Item count = 2
    // Item 1: Connected Address Item (0x00A1, len 4)
    buf.extend_from_slice(&0x00A1u16.to_le_bytes());
    buf.extend_from_slice(&4u16.to_le_bytes());
    buf.extend_from_slice(&ot_conn_id.to_le_bytes());
    // Item 2: Connected Data Item (0x00B1, len = 2 + cip.len())
    buf.extend_from_slice(&0x00B1u16.to_le_bytes());
    buf.extend_from_slice(&((2 + cip.len()) as u16).to_le_bytes());
    buf.extend_from_slice(&seq_count.to_le_bytes());
    buf.extend_from_slice(cip);
    buf
}

fn extract_unconnected_cip_reply(rr_resp: &[u8]) -> Result<&[u8], String> {
    if rr_resp.len() < 16 {
        return Err("Short SendRRData reply".to_string());
    }
    let item_count = u16::from_le_bytes([rr_resp[6], rr_resp[7]]);
    let mut pos = 8usize;
    for _ in 0..item_count {
        if pos + 4 > rr_resp.len() {
            break;
        }
        let item_type = u16::from_le_bytes([rr_resp[pos], rr_resp[pos + 1]]);
        let item_len = u16::from_le_bytes([rr_resp[pos + 2], rr_resp[pos + 3]]) as usize;
        pos += 4;
        if pos + item_len > rr_resp.len() {
            return Err("Truncated CPF item in SendRRData".to_string());
        }
        if item_type == 0x00B2 {
            return Ok(&rr_resp[pos..pos + item_len]);
        }
        pos += item_len;
    }
    Err("Missing Unconnected Data Item (0x00B2) in SendRRData reply".to_string())
}

fn extract_connected_cip_reply(unit_resp: &[u8]) -> Result<&[u8], String> {
    if unit_resp.len() < 16 {
        return Err("Short SendUnitData reply".to_string());
    }
    let item_count = u16::from_le_bytes([unit_resp[6], unit_resp[7]]);
    let mut pos = 8usize;
    for _ in 0..item_count {
        if pos + 4 > unit_resp.len() {
            break;
        }
        let item_type = u16::from_le_bytes([unit_resp[pos], unit_resp[pos + 1]]);
        let item_len = u16::from_le_bytes([unit_resp[pos + 2], unit_resp[pos + 3]]) as usize;
        pos += 4;
        if pos + item_len > unit_resp.len() {
            return Err("Truncated CPF item in SendUnitData".to_string());
        }
        if item_type == 0x00B1 && item_len >= 2 {
            // Skip 2-byte CIP sequence count
            return Ok(&unit_resp[pos + 2..pos + item_len]);
        }
        pos += item_len;
    }
    Err("Missing Connected Data Item (0x00B1) in SendUnitData reply".to_string())
}

fn eip_send_only(stream: &mut TcpStream, cmd: u16, session: u32, payload: &[u8]) -> Result<(), String> {
    let mut header = [0u8; 24];
    header[0..2].copy_from_slice(&cmd.to_le_bytes());
    header[2..4].copy_from_slice(&(payload.len() as u16).to_le_bytes());
    header[4..8].copy_from_slice(&session.to_le_bytes());
    stream
        .write_all(&header)
        .map_err(|e| format!("EIP write header failed: {}", e))?;
    if !payload.is_empty() {
        stream
            .write_all(payload)
            .map_err(|e| format!("EIP write payload failed: {}", e))?;
    }
    Ok(())
}

fn eip_exchange(
    stream: &mut TcpStream,
    cmd: u16,
    session: u32,
    payload: &[u8],
) -> Result<(u16, u32, u32, Vec<u8>), String> {
    eip_send_only(stream, cmd, session, payload)?;
    let mut hdr = [0u8; 24];
    stream
        .read_exact(&mut hdr)
        .map_err(|e| format!("EIP read header failed: {}", e))?;
    let r_cmd = u16::from_le_bytes([hdr[0], hdr[1]]);
    let r_len = u16::from_le_bytes([hdr[2], hdr[3]]) as usize;
    let r_sess = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    let r_status = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
    let mut body = vec![0u8; r_len];
    if r_len > 0 {
        stream
            .read_exact(&mut body)
            .map_err(|e| format!("EIP read payload failed: {}", e))?;
    }
    Ok((r_cmd, r_sess, r_status, body))
}

struct DriverState {
    connected: bool,
    last_error: Option<String>,
    sessions: BTreeMap<String, DhrioSession>,
    route_errors: BTreeMap<String, String>,
}

pub struct NativeDhrioPcccDriver {
    routes: BTreeMap<String, ResolvedDhrioRoute>,
    default_plc: String,
    timeout: Duration,
    read_only: AtomicBool,
    state: Mutex<DriverState>,
}

impl NativeDhrioPcccDriver {
    pub fn new(cfg: &DHPlusDriverConfig, read_only: bool) -> Result<Self, String> {
        let (routes, default_plc) = resolve_dhrio_routes(cfg)?;
        Ok(Self {
            routes,
            default_plc,
            timeout: Duration::from_secs_f64(cfg.timeout.clamp(0.5, 30.0)),
            read_only: AtomicBool::new(read_only),
            state: Mutex::new(DriverState {
                connected: false,
                last_error: None,
                sessions: BTreeMap::new(),
                route_errors: BTreeMap::new(),
            }),
        })
    }

    /// Diagnostic helper: test all routes with `ForwardOpen` and, when `probe_pccc` is `true`,
    /// an additional read-only PCCC read (`route.probe_address` or `"S2:0"`).
    /// Always closes sessions with `CIP_FORWARD_CLOSE` + `EIP_UNREGISTER_SESSION`.
    #[allow(dead_code)]
    pub fn test_routes_with_probe(&self, probe_pccc: bool) -> Vec<RouteTestResult> {
        let test_timeout = self.timeout.min(Duration::from_secs(3));
        let mut results = Vec::new();
        for (alias, route) in &self.routes {
            results.push(Self::run_route_diagnostic(
                alias,
                route,
                test_timeout,
                probe_pccc,
                None,
            ));
        }
        results
    }

    /// Optional read-only PCCC probe helper for diagnosing a single configured route alias
    /// with an optional override address (defaults to `route.probe_address` or `"S2:0"`).
    #[allow(dead_code)]
    pub fn probe_route_read_only(
        &self,
        alias: &str,
        probe_address: Option<&str>,
    ) -> Result<RouteTestResult, String> {
        let key = alias.trim().to_uppercase();
        let route = self
            .routes
            .get(&key)
            .ok_or_else(|| format!("Unknown PLC alias '{}'", key))?;
        let test_timeout = self.timeout.min(Duration::from_secs(3));
        Ok(Self::run_route_diagnostic(
            &key,
            route,
            test_timeout,
            true,
            probe_address,
        ))
    }

    fn run_route_diagnostic(
        alias: &str,
        route: &ResolvedDhrioRoute,
        timeout: Duration,
        probe_pccc: bool,
        override_probe_addr: Option<&str>,
    ) -> RouteTestResult {
        match DhrioSession::connect(route, timeout) {
            Ok(mut sess) => {
                if !probe_pccc {
                    sess.close();
                    return RouteTestResult {
                        alias: alias.to_string(),
                        plc_type: route.plc_type.clone(),
                        cip_path: route.display_path.clone(),
                        ok: true,
                        detail: format!(
                            "EtherNet/IP + 1756-DHRIO ForwardOpen succeeded (path={}, node_dec={})",
                            route.libplctag_path, route.dhplus_node_dec
                        ),
                        backend: "native_pccc".to_string(),
                    };
                }
                let probe_res = sess.probe_read(route, override_probe_addr);
                sess.close();
                match probe_res {
                    Ok((probed_addr, _val)) => RouteTestResult {
                        alias: alias.to_string(),
                        plc_type: route.plc_type.clone(),
                        cip_path: route.display_path.clone(),
                        ok: true,
                        detail: format!(
                            "EtherNet/IP + 1756-DHRIO ForwardOpen + PCCC read {} succeeded (path={}, node_dec={})",
                            probed_addr, route.libplctag_path, route.dhplus_node_dec
                        ),
                        backend: "native_pccc".to_string(),
                    },
                    Err(err) => RouteTestResult {
                        alias: alias.to_string(),
                        plc_type: route.plc_type.clone(),
                        cip_path: route.display_path.clone(),
                        ok: false,
                        detail: format!(
                            "ForwardOpen succeeded, but PCCC read failed (path={}, node_dec={}): {}",
                            route.libplctag_path, route.dhplus_node_dec, err
                        ),
                        backend: "native_pccc".to_string(),
                    },
                }
            }
            Err(err) => RouteTestResult {
                alias: alias.to_string(),
                plc_type: route.plc_type.clone(),
                cip_path: route.display_path.clone(),
                ok: false,
                detail: format!(
                    "{} (path={}, node_dec={})",
                    err, route.libplctag_path, route.dhplus_node_dec
                ),
                backend: "native_pccc".to_string(),
            },
        }
    }
}

impl PlcDriver for NativeDhrioPcccDriver {
    fn driver_name(&self) -> &'static str {
        "native_pccc"
    }

    fn is_connected(&self) -> bool {
        self.state.lock().unwrap().connected
    }

    fn last_error(&self) -> Option<String> {
        self.state.lock().unwrap().last_error.clone()
    }

    fn is_read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    fn set_read_only(&self, read_only: bool) {
        self.read_only.store(read_only, Ordering::SeqCst);
    }

    fn connect(&self) -> Result<(), String> {
        let mut st = self.state.lock().unwrap();
        let old = std::mem::take(&mut st.sessions);
        for (_, s) in old {
            s.close();
        }
        st.route_errors.clear();
        let mut errors = Vec::new();
        for (alias, route) in &self.routes {
            match DhrioSession::connect(route, self.timeout) {
                Ok(sess) => {
                    st.sessions.insert(alias.clone(), sess);
                }
                Err(e) => {
                    st.route_errors.insert(alias.clone(), e.clone());
                    errors.push(format!("{}: {}", alias, e));
                }
            }
        }
        if st.sessions.is_empty() {
            let msg = format!(
                "Failed to connect to 1756-DHRIO PLC routes: {}",
                errors.join("; ")
            );
            st.connected = false;
            st.last_error = Some(msg.clone());
            return Err(msg);
        }
        st.connected = true;
        st.last_error = if errors.is_empty() {
            None
        } else {
            Some(errors.join("; "))
        };
        Ok(())
    }

    fn disconnect(&self) {
        let mut st = self.state.lock().unwrap();
        let old = std::mem::take(&mut st.sessions);
        for (_, s) in old {
            s.close();
        }
        st.connected = false;
    }

    fn read(&self, addresses: &[String]) -> Result<BTreeMap<String, JsonValue>, String> {
        let mut st = self.state.lock().unwrap();
        if !st.connected {
            return Err("1756-DHRIO driver is not connected".to_string());
        }
        let mut out = BTreeMap::new();
        for raw_addr in addresses {
            let key = raw_addr.trim().to_uppercase();
            let (alias, plc_addr) = split_plc_alias(&key, &self.default_plc);
            let route = self
                .routes
                .get(&alias)
                .ok_or_else(|| format!("Unknown PLC alias '{}' in tag '{}'", alias, key))?;
            let parsed = parse_plc_address(&plc_addr)?;

            // Lazy reconnect per PLC session if needed
            if !st.sessions.contains_key(&alias) {
                match DhrioSession::connect(route, self.timeout) {
                    Ok(sess) => {
                        st.sessions.insert(alias.clone(), sess);
                        st.route_errors.remove(&alias);
                    }
                    Err(err) => {
                        st.route_errors.insert(alias.clone(), err);
                    }
                }
            }
            let sess = st
                .sessions
                .get_mut(&alias)
                .ok_or_else(|| format!("PLC '{}' ({}) is offline", alias, route.display_path))?;

            match sess.read_tag(&route.plc_type, &parsed) {
                Ok(val) => {
                    st.route_errors.remove(&alias);
                    out.insert(key, val);
                }
                Err(err) => {
                    if let Some(old_sess) = st.sessions.remove(&alias) {
                        old_sess.close();
                    }
                    st.route_errors.insert(alias.clone(), err.clone());
                    if st.sessions.is_empty() {
                        st.connected = false;
                    }
                    st.last_error = Some(err.clone());
                    return Err(format!("PLC '{}' read {} failed: {}", alias, plc_addr, err));
                }
            }
        }
        Ok(out)
    }

    fn write(&self, address: &str, value: &JsonValue) -> Result<bool, String> {
        if self.is_read_only() {
            return Err(format!(
                "Read-only shadow mode is enabled; blocked write to {}",
                address.to_uppercase()
            ));
        }
        let mut st = self.state.lock().unwrap();
        if !st.connected {
            return Err("1756-DHRIO driver is not connected".to_string());
        }
        let key = address.trim().to_uppercase();
        let (alias, plc_addr) = split_plc_alias(&key, &self.default_plc);
        let route = self
            .routes
            .get(&alias)
            .ok_or_else(|| format!("Unknown PLC alias '{}' in tag '{}'", alias, key))?;
        let parsed = parse_plc_address(&plc_addr)?;
        let sess = st
            .sessions
            .get_mut(&alias)
            .ok_or_else(|| format!("PLC '{}' ({}) is offline", alias, route.display_path))?;
        sess.write_tag(&route.plc_type, &parsed, value)
    }

    fn get_status(&self) -> JsonValue {
        let st = self.state.lock().unwrap();
        let mut routes_obj = BTreeMap::new();
        let mut all_connected = !self.routes.is_empty();
        for (alias, r) in &self.routes {
            let alias_connected = st.sessions.contains_key(alias);
            if !alias_connected {
                all_connected = false;
            }
            let probe_addr = r
                .probe_address
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("S2:0");
            routes_obj.insert(
                alias.clone(),
                JsonValue::from_pairs([
                    ("path", JsonValue::from(r.display_path.as_str())),
                    ("libplctag_path", JsonValue::from(r.libplctag_path.as_str())),
                    ("dhplus_node_dec", JsonValue::from(r.dhplus_node_dec as i64)),
                    ("plc_type", JsonValue::from(r.plc_type.as_str())),
                    ("probe_address", JsonValue::from(probe_addr)),
                    ("connected", JsonValue::Bool(alias_connected)),
                    (
                        "last_error",
                        st.route_errors
                            .get(alias)
                            .map(|e| JsonValue::from(e.as_str()))
                            .unwrap_or(JsonValue::Null),
                    ),
                ]),
            );
        }
        JsonValue::from_pairs([
            ("driver", JsonValue::from("native_pccc")),
            ("backend", JsonValue::from("native_pccc")),
            ("connected", JsonValue::Bool(st.connected)),
            ("all_routes_connected", JsonValue::Bool(all_connected)),
            ("read_only", JsonValue::Bool(self.is_read_only())),
            ("default_plc", JsonValue::from(self.default_plc.as_str())),
            ("routes", JsonValue::Object(routes_obj)),
            (
                "last_error",
                st.last_error
                    .as_deref()
                    .map(JsonValue::from)
                    .unwrap_or(JsonValue::Null),
            ),
        ])
    }

    fn test_routes(&self) -> Vec<RouteTestResult> {
        self.test_routes_with_probe(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DHPlusPLCRoute;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn encodes_plc5_files_above_255() {
        let parsed = parse_plc_address("B300/106").unwrap();
        assert_eq!(parsed.file_type, 'B');
        assert_eq!(parsed.file_number, 300);
        assert_eq!(parsed.element, 6);
        assert_eq!(parsed.bit, Some(10));
        let encoded = encode_plc5_logical_address(300, 6, None);
        assert_eq!(encoded, vec![0x07, 0x00, 0xFF, 0x2C, 0x01, 0x06]);
    }

    #[test]
    fn enforces_read_only_shadow_mode_and_talks_to_mock_eip_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let events = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let events_srv = events.clone();

        let srv = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            loop {
                let mut hdr = [0u8; 24];
                if sock.read_exact(&mut hdr).is_err() {
                    break;
                }
                let cmd = u16::from_le_bytes([hdr[0], hdr[1]]);
                let len = u16::from_le_bytes([hdr[2], hdr[3]]) as usize;
                let mut body = vec![0u8; len];
                if len > 0 && sock.read_exact(&mut body).is_err() {
                    break;
                }
                match cmd {
                    EIP_REGISTER_SESSION => {
                        events_srv.lock().unwrap().push("REGISTER".to_string());
                        let _ = eip_send_only(&mut sock, EIP_REGISTER_SESSION, 0xCAFE_BABE, &[1, 0, 0, 0]);
                    }
                    EIP_SEND_RR_DATA => {
                        let cip_req = extract_unconnected_cip_reply(&body).unwrap_or(&[]);
                        let svc = cip_req.first().copied().unwrap_or(0);
                        if svc == CIP_FORWARD_CLOSE {
                            events_srv.lock().unwrap().push("FORWARD_CLOSE".to_string());
                            let cip_reply = vec![CIP_FORWARD_CLOSE | 0x80, 0x00, 0x00, 0x00];
                            let rr = wrap_send_rr_data(&cip_reply);
                            let _ = eip_send_only(&mut sock, EIP_SEND_RR_DATA, 0xCAFE_BABE, &rr);
                        } else {
                            events_srv.lock().unwrap().push("FORWARD_OPEN".to_string());
                            // Reply ForwardOpen success with O->T conn ID = 0x11223344
                            let mut cip_reply = vec![CIP_FORWARD_OPEN | 0x80, 0x00, 0x00, 0x00];
                            cip_reply.extend_from_slice(&0x1122_3344u32.to_le_bytes());
                            cip_reply.extend_from_slice(&0x5566_7788u32.to_le_bytes());
                            let rr = wrap_send_rr_data(&cip_reply);
                            let _ = eip_send_only(&mut sock, EIP_SEND_RR_DATA, 0xCAFE_BABE, &rr);
                        }
                    }
                    EIP_SEND_UNIT_DATA => {
                        events_srv.lock().unwrap().push("PCCC_READ".to_string());
                        // Reply PLC-5 Typed Read with 16-bit integer 420
                        let mut cip_reply = vec![CIP_EXECUTE_PCCC | 0x80, 0x00, 0x00, 0x00];
                        // Requestor ID (len=7 + 7 bytes)
                        cip_reply.push(0x07);
                        cip_reply.extend_from_slice(&[0x01, 0x00, 0x78, 0x56, 0x34, 0x12]);
                        // PCCC reply: CMD=0x4F, STS=0, TNS=1,0 + typed descriptor(0x92 = 2-byte signed int) + 420 LE
                        cip_reply.extend_from_slice(&[0x4F, 0x00, 0x01, 0x00, 0x92]);
                        cip_reply.extend_from_slice(&420i16.to_le_bytes());
                        let unit = wrap_send_unit_data(0x1122_3344, 1, &cip_reply);
                        let _ = eip_send_only(&mut sock, EIP_SEND_UNIT_DATA, 0xCAFE_BABE, &unit);
                    }
                    EIP_UNREGISTER_SESSION => {
                        events_srv.lock().unwrap().push("UNREGISTER".to_string());
                        break;
                    }
                    _ => break,
                }
            }
        });

        let mut cfg = DHPlusDriverConfig::default();
        cfg.gateway_ip = Some(format!("127.0.0.1:{}", port));
        cfg.dhrio_slot = 3;
        cfg.dhrio_channel = "a".to_string();
        cfg.dhplus_nodes_octal = true;
        cfg.default_plc = "PLC1".to_string();
        cfg.plcs.insert(
            "PLC1".to_string(),
            DHPlusPLCRoute {
                plc_type: "plc5".to_string(),
                dhplus_node: Some("10".to_string()), // octal 10 = decimal 8
                ..Default::default()
            },
        );

        let drv = NativeDhrioPcccDriver::new(&cfg, true).unwrap();
        assert_eq!(drv.driver_name(), "native_pccc");
        drv.connect().unwrap();
        let st = drv.get_status();
        assert_eq!(st.get_str("driver"), Some("native_pccc"));
        assert_eq!(st.get_str("backend"), Some("native_pccc"));
        assert_eq!(st.get_bool("all_routes_connected"), Some(true));

        let vals = drv.read(&["N301:12".to_string()]).unwrap();
        assert_eq!(vals.get("N301:12"), Some(&JsonValue::Int(420)));
        // Read-only shadow mode must block writes at the driver level
        assert!(drv.write("N301:12", &JsonValue::Int(99)).is_err());
        drv.disconnect();
        let _ = srv.join();

        let recorded = events.lock().unwrap().clone();
        assert_eq!(
            recorded,
            vec![
                "REGISTER",
                "FORWARD_OPEN",
                "PCCC_READ",
                "FORWARD_CLOSE",
                "UNREGISTER"
            ]
        );
    }

    #[test]
    fn test_routes_runs_pccc_probe_and_reports_per_route_status() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        // Spawn mock server that accepts 2 connections:
        // 1) test_routes() probe succeeds (ForwardOpen + PCCC read + ForwardClose + Unregister)
        // 2) connect() for route A succeeds, while route BAD points to an unused closed port
        let srv = thread::spawn(move || {
            for _ in 0..2 {
                let (mut sock, _) = match listener.accept() {
                    Ok(c) => c,
                    Err(_) => break,
                };
                loop {
                    let mut hdr = [0u8; 24];
                    if sock.read_exact(&mut hdr).is_err() {
                        break;
                    }
                    let cmd = u16::from_le_bytes([hdr[0], hdr[1]]);
                    let len = u16::from_le_bytes([hdr[2], hdr[3]]) as usize;
                    let mut body = vec![0u8; len];
                    if len > 0 && sock.read_exact(&mut body).is_err() {
                        break;
                    }
                    match cmd {
                        EIP_REGISTER_SESSION => {
                            let _ = eip_send_only(
                                &mut sock,
                                EIP_REGISTER_SESSION,
                                0xABCD_1234,
                                &[1, 0, 0, 0],
                            );
                        }
                        EIP_SEND_RR_DATA => {
                            let cip_req = extract_unconnected_cip_reply(&body).unwrap_or(&[]);
                            let svc = cip_req.first().copied().unwrap_or(0);
                            if svc == CIP_FORWARD_CLOSE {
                                let cip_reply = vec![CIP_FORWARD_CLOSE | 0x80, 0x00, 0x00, 0x00];
                                let rr = wrap_send_rr_data(&cip_reply);
                                let _ = eip_send_only(&mut sock, EIP_SEND_RR_DATA, 0xABCD_1234, &rr);
                            } else {
                                let mut cip_reply = vec![CIP_FORWARD_OPEN | 0x80, 0x00, 0x00, 0x00];
                                cip_reply.extend_from_slice(&0x2233_4455u32.to_le_bytes());
                                cip_reply.extend_from_slice(&0x6677_8899u32.to_le_bytes());
                                let rr = wrap_send_rr_data(&cip_reply);
                                let _ = eip_send_only(&mut sock, EIP_SEND_RR_DATA, 0xABCD_1234, &rr);
                            }
                        }
                        EIP_SEND_UNIT_DATA => {
                            let mut cip_reply = vec![CIP_EXECUTE_PCCC | 0x80, 0x00, 0x00, 0x00];
                            cip_reply.push(0x07);
                            cip_reply.extend_from_slice(&[0x01, 0x00, 0x78, 0x56, 0x34, 0x12]);
                            cip_reply.extend_from_slice(&[0x4F, 0x00, 0x01, 0x00, 0x92]);
                            cip_reply.extend_from_slice(&7i16.to_le_bytes());
                            let unit = wrap_send_unit_data(0x2233_4455, 1, &cip_reply);
                            let _ = eip_send_only(&mut sock, EIP_SEND_UNIT_DATA, 0xABCD_1234, &unit);
                        }
                        EIP_UNREGISTER_SESSION => break,
                        _ => break,
                    }
                }
            }
        });

        // Reserve an ephemeral port and drop it immediately so route BAD fails TCP connect quickly
        let dead_port = {
            let tmp = TcpListener::bind("127.0.0.1:0").unwrap();
            tmp.local_addr().unwrap().port()
        };

        let mut cfg = DHPlusDriverConfig::default();
        cfg.timeout = 0.5;
        cfg.default_plc = "A".to_string();
        cfg.plcs.insert(
            "A".to_string(),
            DHPlusPLCRoute {
                plc_type: "plc5".to_string(),
                path: Some(format!("127.0.0.1:{}/bp/5/dhrio-a/1", port)),
                probe_address: Some("N7:0".to_string()),
                ..Default::default()
            },
        );
        cfg.plcs.insert(
            "BAD".to_string(),
            DHPlusPLCRoute {
                plc_type: "slc500".to_string(),
                path: Some(format!("127.0.0.1:{}/bp/5/dhrio-a/23", dead_port)),
                ..Default::default()
            },
        );

        let drv = NativeDhrioPcccDriver::new(&cfg, true).unwrap();

        // 1) test_routes() runs ForwardOpen + read-only PCCC probe
        let results = drv.test_routes();
        let res_a = results.iter().find(|r| r.alias == "A").unwrap();
        let res_bad = results.iter().find(|r| r.alias == "BAD").unwrap();
        assert!(res_a.ok, "expected route A probe to succeed: {}", res_a.detail);
        assert!(res_a.detail.contains("PCCC read N7:0 succeeded"));
        assert!(!res_bad.ok);

        // 2) connect() connects A and fails BAD -> per-route status reflects mixed state
        drv.connect().unwrap();
        let status = drv.get_status();
        assert_eq!(status.get_bool("connected"), Some(true));
        assert_eq!(status.get_bool("all_routes_connected"), Some(false));
        let routes = status.get("routes").unwrap();
        assert_eq!(routes.get("A").unwrap().get_bool("connected"), Some(true));
        assert_eq!(
            routes.get("BAD").unwrap().get_bool("connected"),
            Some(false)
        );
        assert!(routes.get("BAD").unwrap().get_str("last_error").is_some());
        assert_eq!(
            routes.get("BAD").unwrap().get_i64("dhplus_node_dec"),
            Some(19)
        );

        drv.disconnect();
        let _ = srv.join();
    }
}
