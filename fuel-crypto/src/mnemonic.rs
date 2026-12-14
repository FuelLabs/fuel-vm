#![cfg(all(feature = "std", feature = "random"))]

use crate::Error;
use coins_bip39::{
    English,
    Entropy,
    Mnemonic,
    WordCount,
};
use rand::Rng;
use zeroize::Zeroizing;

/// Generates a random mnemonic phrase given a random number generator and
/// the number of words to generate, `count`.
pub fn generate_mnemonic_phrase<R: Rng>(
    rng: &mut R,
    count: usize,
) -> Result<String, Error> {
    let count = WordCount::try_from(count)?;
    let mut entropy = Zeroizing::new([0u8; 32]);
    let entropy = &mut entropy[..count.entropy_bytes()];
    // Preserve the byte-by-byte sampling used by the rand 0.8 mnemonic API.
    for byte in entropy.iter_mut() {
        *byte = rng.r#gen();
    }
    let mut phrase =
        Mnemonic::<English>::new_from_entropy(Entropy::from_slice(entropy)?).to_phrase();
    Ok(core::mem::take(&mut *phrase))
}
