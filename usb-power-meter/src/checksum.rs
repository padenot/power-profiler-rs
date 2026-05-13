use crc::{Crc, Algorithm, CRC_16_MODBUS};

/// XOR of all bytes (Shizuku protocol).
pub fn xor(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |acc, &b| acc ^ b)
}

/// Byte sum mod 256 (WITRN, YZXStudio, KingMeter).
pub fn byte_sum(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |acc, &b| acc.wrapping_add(b))
}

const FNIRSI_CRC8_ALGO: Algorithm<u8> = Algorithm {
    width: 8,
    poly: 0x39,
    init: 0x42,
    refin: false,
    refout: false,
    xorout: 0x00,
    check: 0x00,
    residue: 0x00,
};

const FNIRSI_CRC8: Crc<u8> = Crc::<u8>::new(&FNIRSI_CRC8_ALGO);

/// CRC8 with poly=0x39, init=0x42 (FNIRSI devices). Computed over bytes[1..63].
pub fn crc8_fnirsi(data: &[u8]) -> u8 {
    FNIRSI_CRC8.checksum(data)
}

const CRC16: Crc<u16> = Crc::<u16>::new(&CRC_16_MODBUS);

/// CRC16 MODBUS (KingMeter, PowerZ Blue, RuiDeng).
pub fn crc16_modbus(data: &[u8]) -> u16 {
    CRC16.checksum(data)
}
