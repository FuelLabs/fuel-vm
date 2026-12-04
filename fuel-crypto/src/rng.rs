use core::convert::Infallible;

use k256::elliptic_curve::rand_core::{
    TryCryptoRng,
    TryRng,
};
use rand::{
    CryptoRng,
    RngCore,
};

/// Adapts the public rand 0.8 interface to the RNG traits used by RustCrypto.
pub(crate) struct Rand08<'a, R>(pub &'a mut R);

impl<R: RngCore> TryRng for Rand08<'_, R> {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
        Ok(self.0.next_u32())
    }

    fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
        Ok(self.0.next_u64())
    }

    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), Self::Error> {
        self.0.fill_bytes(dest);
        Ok(())
    }
}

impl<R: CryptoRng + RngCore> TryCryptoRng for Rand08<'_, R> {}
