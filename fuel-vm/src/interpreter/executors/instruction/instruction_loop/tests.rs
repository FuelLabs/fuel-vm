use super::*;
use crate::{
    call::Call,
    checked_transaction::IntoChecked,
    interpreter::{
        InterpreterParams,
        MemoryInstance,
    },
    prelude::*,
};
use fuel_asm::{
    GTFArgs,
    Instruction,
    op,
};
use fuel_tx::{
    ConsensusParameters,
    Finalizable,
    Script,
    TransactionBuilder,
};
use fuel_types::canonical::Serialize;

type Vm = Interpreter<MemoryInstance, MemoryStorage, Script>;

fn checked_vm(code: &[[u8; 4]], gas: Word) -> Vm {
    let consensus = ConsensusParameters::default();
    let tx = TransactionBuilder::script(code.iter().flatten().copied().collect(), vec![])
        .script_gas_limit(gas)
        .add_fee_input()
        .finalize()
        .into_checked(Default::default(), &consensus)
        .unwrap()
        .into_ready(0, consensus.gas_costs(), consensus.fee_params(), None)
        .unwrap();
    let mut vm = Vm::with_storage(
        MemoryInstance::new(),
        MemoryStorage::default(),
        InterpreterParams::new(0, &consensus),
    );
    vm.init_script(tx).unwrap();
    vm
}

fn checked_call_vm(
    context: &mut TestBuilder,
    contract: ContractId,
    script: Vec<Instruction>,
) -> Vm {
    let consensus = ConsensusParameters::standard();
    let tx = context
        .start_script(script, Call::new(contract, 0, 0).to_bytes().to_vec())
        .script_gas_limit(1_000_000)
        .contract_input(contract)
        .fee_input()
        .contract_output(&contract)
        .build()
        .into_ready(0, consensus.gas_costs(), consensus.fee_params(), None)
        .unwrap();
    let mut vm = Vm::with_storage(
        MemoryInstance::new(),
        context.get_storage().clone(),
        InterpreterParams::new(0, &consensus),
    );
    vm.init_script(tx).unwrap();
    vm
}

fn words(instructions: &[Instruction]) -> Vec<[u8; 4]> {
    instructions.iter().map(|op| op.to_bytes()).collect()
}

fn compare_entry(mut fast: Vm) -> (ProgramState, Vm, usize) {
    let mut reference = fast.clone();
    // An active debugger with stepping disabled runs the original one-instruction
    // path to completion, including receipts and output/fee finalization.
    reference.set_single_stepping(false);
    assert!(reference.debugger.is_active());
    assert!(!fast.debugger.is_active());
    let before = RETIRED.get();
    let actual = fast.run_program().unwrap();
    let after = RETIRED.get();
    let streamed = after.checked_sub(before).expect("retired count decreased");
    let expected = reference.run_program().unwrap();
    assert_eq!(RETIRED.get(), after, "debugger entered streaming path");
    assert_eq!(actual, expected);
    assert_eq!(fast.registers, reference.registers);
    assert_eq!(fast.memory(), reference.memory());
    assert_eq!(fast.receipts(), reference.receipts());
    assert_eq!(fast.tx, reference.tx);
    (actual, fast, streamed)
}

#[test]
fn script_entry_uses_instruction_loop_and_single_step_bypasses_it() {
    let code = words(&[
        op::cfei(144),
        op::move_(16, RegId::SSP),
        op::addi(17, 16, 64),
        op::movi(18, 35),
        op::sw(16, 18, 0),
        op::mcpi(17, 16, 8),
        op::lw(19, 17, 0),
        op::ret(19),
    ]);
    let vm = checked_vm(&code, 1_000_000);
    let mut stepped = vm.clone();
    let pc = stepped.registers[RegId::PC];
    let before = RETIRED.get();
    stepped.execute::<false>().unwrap();
    assert_eq!(stepped.registers[RegId::PC], pc + 4);
    assert_eq!(RETIRED.get(), before);
    let (state, _, count) = compare_entry(vm);
    assert_eq!(state, ProgramState::Return(35));
    assert!(
        count >= 7,
        "real script did not run through all mixed operations"
    );
}

#[test]
fn instruction_loop_reads_modified_operands_from_live_memory() {
    // The fetch rule checks the start address. A legal unaligned fetch at SSP-1
    // therefore observes three live operand bytes in the owned stack above SSP.
    let encoded = op::movi(22, 0xabc).to_bytes();
    let code = words(&[
        op::cfei(32),
        op::movi(18, encoded[1].into()),
        op::movi(19, encoded[2].into()),
        op::movi(20, encoded[3].into()),
        op::sb(RegId::SSP, 18, 0),
        op::sb(RegId::SSP, 19, 1),
        op::sb(RegId::SSP, 20, 2),
        op::subi(16, RegId::SSP, 1),
        op::jal(RegId::ZERO, 16, 0),
        op::ret(RegId::ONE),
    ]);
    let mut fast = checked_vm(&code, 1_000_000);
    let end = fast.registers[RegId::SSP];
    // The loader supplies the executable opcode; all operand writes below use guest SB.
    fast.memory_mut()
        .write_bytes_noownerchecks(end - 1, [encoded[0]])
        .unwrap();
    let mut reference = fast.clone();
    let first = fast.fetch_instruction().unwrap();
    let e = fast.run_instruction_loop(first).unwrap_err();
    let f = loop {
        match reference.execute::<false>() {
            Ok(ExecuteState::Proceed) => (),
            Ok(other) => panic!("unexpected control result: {other:?}"),
            Err(e) => break e,
        }
    };
    assert_eq!(e.instruction(), f.instruction());
    assert_eq!(e.panic_reason(), Some(PanicReason::MemoryNotExecutable));
    assert_eq!(e.panic_reason(), f.panic_reason());
    assert_eq!(fast.registers[22], 0xabc);
    assert_eq!(fast.registers[RegId::PC], end + 3);
    assert_eq!(fast.registers, reference.registers);
    assert_eq!(fast.memory(), reference.memory());
}

// A deterministic generator keeps a failing program reproducible by its seed.
fn random(state: &mut u64) -> u32 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (*state >> 32) as u32
}

#[test]
fn instruction_loop_matches_single_instruction_execution_for_random_scripts() {
    let mut retired = 0;
    for seed in 0_u64..96 {
        let mut state = seed.wrapping_add(9209);
        let mut program = vec![
            op::cfei(192),
            op::move_(16, RegId::SSP),
            op::addi(17, 16, 64),
            op::movi(18, 8),
            op::movi(19, 2),
            op::flag(19),
            op::movi(32, 7),
        ];
        let sources = [
            32,
            33,
            34,
            35,
            36,
            37,
            38,
            39,
            u8::from(RegId::PC),
            u8::from(RegId::CGAS),
            u8::from(RegId::GGAS),
            u8::from(RegId::OF),
            u8::from(RegId::ERR),
            u8::from(RegId::ZERO),
            u8::from(RegId::ONE),
        ];
        for _ in 0..48 {
            let a = 32 + (random(&mut state) % 8) as u8;
            let b = sources[(random(&mut state) as usize) % sources.len()];
            let c = sources[(random(&mut state) as usize) % sources.len()];
            let imm = (random(&mut state) % 24) as u16;
            let op = match random(&mut state) % 24 {
                0 => op::move_(a, b),
                1 => op::movi(a, imm.into()),
                2 => op::add(a, b, c),
                3 => op::addi(a, b, imm),
                4 => op::sub(a, b, c),
                5 => op::subi(a, b, imm),
                6 => op::mul(a, b, c),
                7 => op::muli(a, b, imm),
                8 => op::xor(a, b, c),
                9 => op::andi(a, b, imm),
                10 => op::or(a, b, c),
                11 => op::not(a, b),
                12 => op::eq(a, b, c),
                13 => op::lt(a, b, c),
                14 => op::lw(a, 16, imm % 6),
                15 => op::sw(17, b, imm % 5),
                16 => op::lb(a, 17, imm),
                17 => op::sb(16, b, imm),
                18 => op::mcpi(16, 17, imm),
                19 => op::mcp(17, 16, 18),
                20 => op::jnzf(a, RegId::ZERO, 1),
                21 => op::gt(a, b, c),
                22 => op::ori(a, b, imm),
                _ => op::xori(a, b, imm),
            };
            program.push(op);
        }
        program.extend([op::move_(40, 32), op::ret(40), op::ret(RegId::ONE)]);
        let gas = if seed % 4 == 0 {
            10 + (seed * 5)
        } else {
            1_000_000
        };
        let (_, _, n) = compare_entry(checked_vm(&words(&program), gas));
        retired += n;
    }
    assert!(retired > 2500);
}

#[test]
fn instruction_loop_matches_single_instruction_execution_for_raw_operands() {
    use Opcode::*;

    let opcodes = [
        MOVE, MOVI, NOT, AND, ANDI, OR, ORI, XOR, XORI, EQ, GT, LT, ADD, ADDI, SUB, SUBI,
        MUL, MULI, LW, LB, SW, SB, MCP, MCPI, JAL, JNZF, JNZB, JMPF, JMPB, PSHL, PSHH,
        POPL, POPH, CFEI, CFSI,
    ];
    let prelude = words(&[op::cfei(64), op::move_(16, RegId::SSP), op::movi(17, 8)]);
    let mut seed = 1031;
    for opcode in opcodes {
        // All-zero operands exercise reserved destinations. All-one operands
        // exercise nonzero reserved bits. The other cases vary the full operand word.
        let operands = [0, u32::MAX]
            .into_iter()
            .chain((0..8).map(|_| random(&mut seed)));
        for operands in operands {
            let mut raw = operands.to_be_bytes();
            raw[0] = opcode as u8;
            let mut program = prelude.clone();
            program.extend([raw, op::ret(RegId::ONE).to_bytes()]);
            let (_, _, retired) = compare_entry(checked_vm(&program, 2_000));
            assert!(
                retired >= prelude.len(),
                "execution did not reach {raw:02x?}"
            );
        }
    }
}

#[test]
fn instruction_loop_matches_single_instruction_execution_on_faults_and_jumps() {
    let mut invalid = op::move_(16, RegId::ONE).to_bytes();
    invalid[3] |= 1;
    let ends = [
        invalid,
        op::subi(RegId::ZERO, RegId::ZERO, 1).to_bytes(),
        op::subi(21, RegId::ZERO, 1).to_bytes(),
        op::lw(RegId::ZERO, RegId::GGAS, 4095).to_bytes(),
        op::sw(RegId::IS, 16, 0).to_bytes(),
        op::mcpi(16, 16, 8).to_bytes(),
        op::mcp(16, 17, RegId::CGAS).to_bytes(),
        op::jal(RegId::ONE, 16, 0).to_bytes(),
        op::jnzb(RegId::ONE, RegId::GGAS, 4095).to_bytes(),
        op::cfsi(8192).to_bytes(),
        [0, 31, 91, 115],
    ];
    for raw in ends {
        let mut seq = words(&[
            op::cfei(64),
            op::move_(16, RegId::SSP),
            op::addi(17, 16, 32),
        ]);
        seq.extend([raw, op::ret(RegId::ONE).to_bytes()]);
        for gas in [0, 1, 8, 1000, 1_000_000] {
            let _ = compare_entry(checked_vm(&seq, gas));
        }
    }
    let seq = words(&[
        op::movi(17, 2),
        op::subi(17, 17, 1),
        op::jnzb(17, RegId::ZERO, 0),
        op::jal(20, 20, 0),
        op::jmpf(RegId::ZERO, 0),
        op::ret(17),
    ]);
    let (state, _, n) = compare_entry(checked_vm(&seq, 1000));
    assert_eq!(state, ProgramState::Return(0));
    assert!(n >= 7);
}

#[test]
fn masked_push_pop_preserves_register_groups_stack_and_gas() {
    let mask = (1 << 23) | 1;
    let code = words(&[
        op::movi(16, 11),
        op::movi(39, 21),
        op::movi(40, 31),
        op::movi(63, 41),
        op::pshl(mask),
        op::pshh(mask),
        op::movi(31, 77),
        op::sw(RegId::SSP, 31, 0),
        op::movi(16, 0),
        op::movi(39, 0),
        op::movi(40, 0),
        op::movi(63, 0),
        op::poph(mask),
        op::popl(mask),
        op::ret(16),
    ]);
    let (state, vm, retired) = compare_entry(checked_vm(&code, 1_000_000));
    assert_eq!(state, ProgramState::Return(77));
    assert_eq!(vm.registers[39], 21);
    assert_eq!(vm.registers[40], 31);
    assert_eq!(vm.registers[63], 41);
    assert_eq!(vm.registers[RegId::SP], vm.registers[RegId::SSP]);
    assert_eq!(
        retired,
        code.len() - 1,
        "all four mask operations must retire inside the stream"
    );

    for mask in [0, 1, 1 << 23, 0xAAAAAA, 0xFFFFFF] {
        let code = words(&[
            op::pshh(mask),
            op::pshl(mask),
            op::popl(mask),
            op::poph(mask),
            op::ret(RegId::ONE),
        ]);
        let affordable = checked_vm(&code, 1000);
        let price = affordable.gas_costs();
        let first = price.pshh();
        let second = first + price.pshl();
        let third = second + price.popl();
        let fourth = third + price.poph();
        for budget in [
            0,
            first.saturating_sub(1),
            first,
            second,
            third,
            fourth,
            fourth + price.ret(),
        ] {
            let (_, _, n) = compare_entry(checked_vm(&code, budget));
            if budget >= fourth {
                assert_eq!(n, 4);
            }
        }
    }
}

#[test]
fn masked_push_pop_checks_stack_underflow_and_heap_overlap() {
    let code = words(&[op::pshl(1), op::poph(3), op::ret(RegId::ONE)]);
    let (state, vm, retired) = compare_entry(checked_vm(&code, 10000));
    assert_eq!(state, ProgramState::Revert(0));
    assert_eq!(retired, 1);
    assert_eq!(vm.registers[RegId::SP], vm.registers[RegId::SSP] + 8);
    let code = words(&[op::pshl(1), op::pshh(1), op::ret(RegId::ONE)]);
    let mut vm = checked_vm(&code, 10000);
    // Materialize a valid heap leaving one word for the stack. The first push
    // exactly touches HP; the second must trap without committing its stack change.
    let free = vm.registers[RegId::HP] - vm.registers[RegId::SP];
    vm.allocate(free - 8).unwrap();
    let (state, vm, retired) = compare_entry(vm);
    assert_eq!(state, ProgramState::Revert(0));
    assert_eq!(retired, 1);
    assert_eq!(vm.registers[RegId::SP], vm.registers[RegId::HP]);
}

#[test]
fn masked_push_pop_preserves_registers_across_nested_calls() {
    let mut context = TestBuilder::new(7331);
    let callee = vec![
        op::movi(16, 11),
        op::movi(40, 31),
        op::pshl(1),
        op::pshh(1),
        op::movi(16, 0),
        op::movi(40, 0),
        op::poph(1),
        op::popl(1),
        op::cfei(8),
        op::sw(RegId::SSP, 16, 0),
        op::lw(16, RegId::SSP, 0),
        op::cfsi(8),
        op::log(16, 40, RegId::ZERO, RegId::ZERO),
        op::ret(16),
    ];
    let id = context.setup_contract(callee, None, None).contract_id;
    let script = vec![
        op::movi(16, 111),
        op::movi(40, 222),
        op::pshl(1),
        op::pshh(1),
        op::gtf_args(17, RegId::ZERO, GTFArgs::ScriptData),
        op::call(17, RegId::ZERO, RegId::ZERO, RegId::CGAS),
        op::movi(16, 0),
        op::movi(40, 0),
        op::poph(1),
        op::popl(1),
        op::log(16, 40, RegId::ZERO, RegId::ZERO),
        op::ret(16),
    ];
    let caller_instruction_count = script.len();
    let (state, vm, retired) = compare_entry(checked_call_vm(&mut context, id, script));
    assert_eq!(state, ProgramState::Return(111));
    assert!(
        retired > caller_instruction_count,
        "instruction loop did not run in the callee"
    );
    let logs: Vec<_> = vm
        .receipts()
        .iter()
        .filter_map(|r| match r {
            Receipt::Log { id, ra, rb, .. } => Some((*id, *ra, *rb)),
            _ => None,
        })
        .collect();
    assert_eq!(logs, vec![(id, 11, 31), (ContractId::default(), 111, 222)]);
}

#[test]
fn instruction_loop_rejects_callee_writes_to_the_callers_heap() {
    let mut context = TestBuilder::new(1031);
    let contract = context
        .setup_contract(
            vec![op::sw(RegId::HP, RegId::ONE, 0), op::ret(RegId::ONE)],
            None,
            None,
        )
        .contract_id;
    let script = vec![
        op::movi(16, 8),
        op::aloc(16),
        op::gtf_args(17, RegId::ZERO, GTFArgs::ScriptData),
        op::call(17, RegId::ZERO, RegId::ZERO, RegId::CGAS),
        op::ret(RegId::ONE),
    ];
    let (state, vm, _) = compare_entry(checked_call_vm(&mut context, contract, script));
    assert_eq!(state, ProgramState::Revert(0));
    assert!(vm.receipts().iter().any(|receipt| matches!(
        receipt,
        Receipt::Panic { id, reason, .. }
            if *id == contract && reason.reason() == &PanicReason::MemoryOwnership
    )));
}
