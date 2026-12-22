use latest_fuel_tx::{
    Input,
    Transaction,
    TxPointer,
    field::Inputs,
};

#[test]
fn default_transaction_matches_v0_58_2() {
    // Serialized by fuel-tx v0.58.2 from Transaction::default_test_tx().
    // The original test also verified that the v0.58.2 decoder accepted these bytes.
    let legacy = include_bytes!("fixtures/tx-v0.58.2.postcard");
    let current = Transaction::default_test_tx();

    assert_eq!(
        postcard::from_bytes::<Transaction>(legacy).unwrap(),
        current
    );
    assert_eq!(postcard::to_allocvec(&current).unwrap(), legacy);
}

#[test]
fn latest_can_deserialize_previous_tx_pointer() {
    for index in 0..=u16::MAX {
        // A v0.59.3 pointer consists of the u32 height and u16 index.
        // These encodings were checked against that release for every index.
        let legacy_bytes = postcard::to_allocvec(&(1u32, index)).unwrap();
        let legacy_string = format!("00000001{index:04x}");
        let expected = TxPointer::new(1u32.into(), index.into());

        assert_eq!(postcard::to_allocvec(&expected).unwrap(), legacy_bytes);
        assert_eq!(expected.to_string(), legacy_string);
        assert_eq!(
            postcard::from_bytes::<TxPointer>(&legacy_bytes).unwrap(),
            expected
        );
        assert_eq!(legacy_string.parse::<TxPointer>().unwrap(), expected);
    }
}

#[test]
fn latest_can_deserialize_previous_tx_pointer_in_tx() {
    // Serialized by fuel-tx v0.59.3 from an empty script with one coin-predicate
    // input. Only the Postcard u16 at byte 142 varies across the 65,536 indexes.
    const POINTER_INDEX_OFFSET: usize = 142;
    let legacy = include_bytes!("fixtures/tx-v0.59.3-with-pointer.postcard");

    for index in 0..=u16::MAX {
        let index_bytes = postcard::to_allocvec(&index).unwrap();
        let bytes = [
            &legacy[..POINTER_INDEX_OFFSET],
            &index_bytes,
            &legacy[POINTER_INDEX_OFFSET + 1..],
        ]
        .concat();
        let Transaction::Script(tx) =
            postcard::from_bytes::<Transaction>(&bytes).unwrap()
        else {
            panic!("Expected a script transaction");
        };
        let [Input::CoinPredicate(input)] = tx.inputs().as_slice() else {
            panic!("Expected one coin predicate input");
        };
        assert_eq!(input.tx_pointer, TxPointer::new(0u32.into(), index.into()));
    }
}

#[cfg(feature = "da-compression")]
mod da_compression {
    use core::convert::Infallible;

    use latest_fuel_compression::{
        CompressibleBy as LatestCompressibleBy,
        RegistryKey as LatestRegistryKey,
    };

    use latest_fuel_tx::{
        Address as LatestAddress,
        AssetId as LatestAssetId,
        CompressedUtxoId as LatestCompressedUtxoId,
        ContractId as LatestContractId,
        ScriptCode as LatestScriptCode,
        TxPointer as LatestTxPointer,
        UtxoId as LatestUtxoId,
        input::PredicateCode as LatestPredicateCode,
    };
    struct TestContext;

    impl latest_fuel_compression::ContextError for TestContext {
        type Error = Infallible;
    }

    impl LatestCompressibleBy<TestContext> for LatestUtxoId {
        async fn compress_with(
            &self,
            _ctx: &mut TestContext,
        ) -> Result<LatestCompressedUtxoId, Infallible> {
            let key = LatestCompressedUtxoId {
                tx_pointer: LatestTxPointer::default(),
                output_index: self.output_index(),
            };
            Ok(key)
        }
    }

    impl LatestCompressibleBy<TestContext> for LatestAddress {
        async fn compress_with(
            &self,
            _ctx: &mut TestContext,
        ) -> Result<LatestRegistryKey, Infallible> {
            Ok(LatestRegistryKey::DEFAULT_VALUE)
        }
    }

    impl LatestCompressibleBy<TestContext> for LatestAssetId {
        async fn compress_with(
            &self,
            _ctx: &mut TestContext,
        ) -> Result<LatestRegistryKey, Infallible> {
            Ok(LatestRegistryKey::DEFAULT_VALUE)
        }
    }

    impl LatestCompressibleBy<TestContext> for LatestContractId {
        async fn compress_with(
            &self,
            _ctx: &mut TestContext,
        ) -> Result<LatestRegistryKey, Infallible> {
            Ok(LatestRegistryKey::DEFAULT_VALUE)
        }
    }

    impl LatestCompressibleBy<TestContext> for LatestScriptCode {
        async fn compress_with(
            &self,
            _ctx: &mut TestContext,
        ) -> Result<LatestRegistryKey, Infallible> {
            Ok(LatestRegistryKey::DEFAULT_VALUE)
        }
    }

    impl LatestCompressibleBy<TestContext> for LatestPredicateCode {
        async fn compress_with(
            &self,
            _ctx: &mut TestContext,
        ) -> Result<LatestRegistryKey, Infallible> {
            Ok(LatestRegistryKey::DEFAULT_VALUE)
        }
    }

    #[tokio::test]
    async fn legacy_fee_transaction_keeps_its_wire_formats() {
        // v0.66.4 serialized this transaction and its compressed form using TestContext.
        let tx = latest_fuel_tx::TransactionBuilder::script(vec![], vec![])
            .add_fee_input()
            .max_fee_limit(1)
            .expiration(100.into())
            .owner(0)
            .finalize_as_transaction();
        let plain = include_bytes!("../fixtures/fee-policy-0.66.4.postcard");
        assert_eq!(
            postcard::from_bytes::<latest_fuel_tx::Transaction>(plain).unwrap(),
            tx
        );
        assert_eq!(postcard::to_allocvec(&tx).unwrap(), plain.as_slice());

        let compressed = tx.compress_with(&mut TestContext).await.unwrap();
        let old = include_bytes!("../fixtures/fee-policy-0.66.4-compressed.postcard");
        assert_eq!(
            postcard::from_bytes::<latest_fuel_tx::CompressedTransaction>(old).unwrap(),
            compressed
        );
        assert_eq!(postcard::to_allocvec(&compressed).unwrap(), old.as_slice());
    }

    #[tokio::test]
    async fn compressed_transaction_matches_v0_58_2() {
        let tx = latest_fuel_tx::Transaction::default_test_tx();
        let tx = tx.compress_with(&mut TestContext).await.unwrap();
        let bytes = postcard::to_allocvec(&tx).unwrap();

        // Produced by compress_with on the default v0.58.2 test transaction
        // with the same registry keys and UTXO mapping as TestContext above.
        let legacy = include_bytes!("fixtures/tx-v0.58.2-compressed.postcard");
        assert_eq!(bytes, legacy);
    }
}
