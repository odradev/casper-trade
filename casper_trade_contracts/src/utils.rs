use alloc::string::{String, ToString};
use core::str::FromStr;

use odra::{
    casper_types::U256,
    prelude::{Address, Addressable},
};

pub fn expand_to_18_decimals(amount: u64) -> U256 {
    let amount = U256::from(amount);
    amount.saturating_mul(U256::from(10).pow(U256::from(18)))
}

pub fn expand_to_9_decimals(amount: u64) -> U256 {
    let amount = U256::from(amount);
    amount.saturating_mul(U256::from(10).pow(U256::from(9)))
}

/// Orders two tokens the way the factory does: by address, so a pair's token0 is the lower address.
pub fn sort_tokens<T: Addressable>(token_a: T, token_b: T) -> (T, T) {
    if token_a.address() < token_b.address() {
        (token_a, token_b)
    } else {
        (token_b, token_a)
    }
}

pub fn zero_address() -> Address {
    Address::from_str("hash-0000000000000000000000000000000000000000000000000000000000000000")
        .unwrap()
}

/// Encode prices in UQ112x112 format
/// Returns [price0, price1] where:
/// - price0 = reserve1 * 2^112 / reserve0 (price of token0 in terms of token1)
/// - price1 = reserve0 * 2^112 / reserve1 (price of token1 in terms of token0)
pub fn encode_price(reserve0: U256, reserve1: U256) -> (U256, U256) {
    let q112 = U256::from(2u128).pow(U256::from(112));
    let price0 = (reserve1 * q112) / reserve0;
    let price1 = (reserve0 * q112) / reserve1;
    (price0, price1)
}
pub fn contract_name(token0_name: &str, token1_name: &str) -> String {
    "CSPR.trade: ".to_string() + token0_name + " - " + token1_name
}

/// The name of a new pair in the PairFactory: `lp_` and the bytes in hex.
pub fn child_name(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut name = String::from("lp_");
    for byte in bytes {
        name.push(HEX[(byte >> 4) as usize] as char);
        name.push(HEX[(byte & 0x0f) as usize] as char);
    }
    name
}

pub fn contract_symbol(token0_symbol: &str, token1_symbol: &str) -> String {
    token0_symbol.to_string() + "-" + token1_symbol + " LP"
}
