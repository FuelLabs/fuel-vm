//! Execute consecutive word, memory and control instructions from live guest memory.

use super::*;
use fuel_types::Word;

#[cfg(all(test, feature = "std", feature = "test-helpers"))]
std::thread_local! {
    static RETIRED: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

impl<M, S, Tx, Ecal, V> Interpreter<M, S, Tx, Ecal, V>
where
    M: Memory,
    S: InterpreterStorage,
    Tx: ExecutableTransaction,
    Ecal: EcalHandler,
    V: Verifier,
{
    /// Return the already-fetched first instruction outside the streaming subset.
    /// A caller with earlier script optimizations may pass the word through those
    /// gates again if the stream advanced the program counter.
    #[inline]
    pub(in crate::interpreter) fn stream_mixed94(
        &mut self,
        first: [u8; 4],
    ) -> Result<([u8; 4], bool), InterpreterError<S::DataError>> {
        let mut raw = first;
        let mut retired = false;
        loop {
            let word = u32::from_be_bytes(raw);
            let Ok(opcode) = Opcode::try_from(raw[0]) else {
                return Ok((raw, retired));
            };
            let a = ((word >> 18) & 63) as usize;
            let b = ((word >> 12) & 63) as usize;
            let c = ((word >> 6) & 63) as usize;
            let imm12 = Word::from(word & 0xfff);
            let pc = self.registers[RegId::PC];
            // Successful fetch guarantees pc < VM_MAX_RAM.
            #[allow(clippy::arithmetic_side_effects)]
            let mut next = pc + 4;

            macro_rules! fail {
                ($reason:expr) => {
                    return Err(InterpreterError::from_runtime(($reason).into(), word))
                };
            }
            macro_rules! checked {
                ($expr:expr) => {
                    match $expr {
                        Ok(value) => value,
                        Err(reason) => fail!(reason),
                    }
                };
            }
            macro_rules! valid_encoding {
                ($mask:expr) => {
                    // A zero mask denotes an instruction with no reserved operand bits.
                    #[allow(clippy::bad_bit_mask)]
                    if word & $mask != 0 {
                        fail!(PanicReason::InvalidInstruction)
                    }
                };
            }
            macro_rules! writable {
                () => {
                    if a < usize::from(RegId::WRITABLE) {
                        fail!(PanicReason::ReservedRegisterNotWritable)
                    }
                };
            }
            // Reserved bits are checked before charging. Destination restrictions,
            // operands and arithmetic flags are observed after the debit.
            macro_rules! charge {
                ($price:ident) => {
                    checked!(self.gas_charge(self.gas_costs().$price()))
                };
            }
            macro_rules! set {
                ($price:ident, $mask:expr, $expression:expr) => {{
                    valid_encoding!($mask);
                    charge!($price);
                    writable!();
                    let value = $expression;
                    self.registers[a] = value;
                    self.registers[RegId::OF] = 0;
                    self.registers[RegId::ERR] = 0;
                }};
            }
            macro_rules! wide {
                ($price:ident, $mask:expr, $operation:ident, $rhs:expr) => {{
                    valid_encoding!($mask);
                    charge!($price);
                    writable!();
                    let left = u128::from(self.registers[b]);
                    let result = left.$operation(u128::from($rhs));
                    let high = (result >> 64) as u64;
                    if high != 0
                        && self.registers[RegId::FLAG] & fuel_asm::Flags::WRAPPING.bits()
                            == 0
                    {
                        fail!(PanicReason::ArithmeticOverflow)
                    }
                    self.registers[RegId::OF] = high;
                    self.registers[RegId::ERR] = 0;
                    #[allow(clippy::cast_possible_truncation)] // The high word is in OF.
                    let low = result as Word;
                    self.registers[a] = low;
                }};
            }
            let address = |base: Word, offset: Word| {
                base.checked_add(offset).ok_or(PanicReason::MemoryOverflow)
            };
            match opcode {
                Opcode::MOVE => set!(move_op, 0xfff, self.registers[b]),
                Opcode::MOVI => set!(movi, 0, Word::from(word & 0x3ffff)),
                Opcode::NOT => set!(not, 0xfff, !self.registers[b]),
                Opcode::AND => set!(and, 63, self.registers[b] & self.registers[c]),
                Opcode::ANDI => set!(andi, 0, self.registers[b] & imm12),
                Opcode::OR => set!(or, 63, self.registers[b] | self.registers[c]),
                Opcode::ORI => set!(ori, 0, self.registers[b] | imm12),
                Opcode::XOR => set!(xor, 63, self.registers[b] ^ self.registers[c]),
                Opcode::XORI => set!(xori, 0, self.registers[b] ^ imm12),
                Opcode::EQ => {
                    set!(eq_, 63, Word::from(self.registers[b] == self.registers[c]))
                }
                Opcode::GT => {
                    set!(gt, 63, Word::from(self.registers[b] > self.registers[c]))
                }
                Opcode::LT => {
                    set!(lt, 63, Word::from(self.registers[b] < self.registers[c]))
                }
                Opcode::ADD => wide!(add, 63, wrapping_add, self.registers[c]),
                Opcode::ADDI => wide!(addi, 0, wrapping_add, imm12),
                Opcode::SUB => wide!(sub, 63, wrapping_sub, self.registers[c]),
                Opcode::SUBI => wide!(subi, 0, wrapping_sub, imm12),
                Opcode::MUL => wide!(mul, 63, wrapping_mul, self.registers[c]),
                Opcode::MULI => wide!(muli, 0, wrapping_mul, imm12),
                Opcode::LW => {
                    charge!(lw);
                    writable!();
                    let addr = checked!(address(self.registers[b], imm12 * 8));
                    self.registers[a] =
                        Word::from_be_bytes(checked!(self.memory().read_bytes(addr)));
                }
                Opcode::LB => {
                    charge!(lb);
                    writable!();
                    let addr = checked!(address(self.registers[b], imm12));
                    self.registers[a] =
                        Word::from(checked!(self.memory().read_bytes::<_, 1>(addr))[0]);
                }
                Opcode::SW => {
                    charge!(sw);
                    let addr = checked!(address(self.registers[a], imm12 * 8));
                    let bytes = self.registers[b].to_be_bytes();
                    let owner = self.ownership_registers();
                    checked!(self.memory.as_mut().write_bytes(owner, addr, bytes));
                }
                Opcode::SB => {
                    charge!(sb);
                    let addr = checked!(address(self.registers[a], imm12));
                    #[allow(clippy::cast_possible_truncation)] // SB stores the low byte.
                    let byte = self.registers[b] as u8;
                    let owner = self.ownership_registers();
                    checked!(self.memory.as_mut().write_bytes(owner, addr, [byte]));
                }
                Opcode::MCP | Opcode::MCPI => {
                    let (len, price) = if opcode == Opcode::MCP {
                        valid_encoding!(63);
                        // MCP observes its register length before the debit, unlike its
                        // pointers.
                        (self.registers[c], self.gas_costs().mcp())
                    } else {
                        (imm12, self.gas_costs().mcpi())
                    };
                    checked!(self.gas_charge(price.resolve(len)));
                    let dst = self.registers[a];
                    let src = self.registers[b];
                    let owner = self.ownership_registers();
                    checked!(self.memory.as_mut().memcopy(dst, src, len, owner));
                }
                Opcode::JAL => {
                    charge!(jmp);
                    if a != usize::from(RegId::ZERO) {
                        writable!();
                        self.registers[a] = next;
                    }
                    // A JAL may use the very register it just wrote as its target.
                    next = self.registers[b].saturating_add(imm12 * 4);
                    if next >= crate::consts::VM_MAX_RAM {
                        fail!(PanicReason::MemoryOverflow)
                    }
                }
                Opcode::JNZF | Opcode::JNZB | Opcode::JMPF | Opcode::JMPB => {
                    let conditional = matches!(opcode, Opcode::JNZF | Opcode::JNZB);
                    match opcode {
                        Opcode::JNZF => charge!(jnzf),
                        Opcode::JNZB => charge!(jnzb),
                        Opcode::JMPF => charge!(jmpf),
                        _ => charge!(jmpb),
                    }
                    if !conditional || self.registers[a] != 0 {
                        let offset = if conditional {
                            self.registers[b].saturating_add(imm12)
                        } else {
                            self.registers[a].saturating_add(Word::from(word & 0x3ffff))
                        };
                        let distance = offset.saturating_add(1).saturating_mul(4);
                        next = if matches!(opcode, Opcode::JNZB | Opcode::JMPB) {
                            checked!(
                                pc.checked_sub(distance)
                                    .ok_or(PanicReason::MemoryOverflow)
                            )
                        } else {
                            pc.saturating_add(distance)
                        };
                        if next >= crate::consts::VM_MAX_RAM {
                            fail!(PanicReason::MemoryOverflow)
                        }
                    }
                }
                Opcode::PSHL | Opcode::PSHH | Opcode::POPL | Opcode::POPH => {
                    use crate::constraints::reg_key::ProgramRegistersSegment::{
                        High,
                        Low,
                    };
                    let mask = fuel_asm::Imm24::new(word & 0xff_ffff);
                    match opcode {
                        Opcode::PSHL => {
                            charge!(pshl);
                            checked!(self.push_selected_registers(Low, mask));
                        }
                        Opcode::PSHH => {
                            charge!(pshh);
                            checked!(self.push_selected_registers(High, mask));
                        }
                        Opcode::POPL => {
                            charge!(popl);
                            checked!(self.pop_selected_registers(Low, mask));
                        }
                        _ => {
                            charge!(poph);
                            checked!(self.pop_selected_registers(High, mask));
                        }
                    }
                }
                Opcode::CFEI => {
                    let bytes = Word::from(word & 0xff_ffff);
                    checked!(self.gas_charge(self.gas_costs().cfei().resolve(bytes)));
                    checked!(self.stack_pointer_overflow(Word::overflowing_add, bytes));
                }
                Opcode::CFSI => {
                    charge!(cfsi);
                    checked!(self.stack_pointer_overflow(
                        Word::overflowing_sub,
                        Word::from(word & 0xff_ffff)
                    ));
                }
                _ => return Ok((raw, retired)),
            }
            self.registers[RegId::PC] = next;
            retired = true;
            #[cfg(all(test, feature = "std", feature = "test-helpers"))]
            RETIRED.set(
                RETIRED
                    .get()
                    .checked_add(1)
                    .expect("retired count overflow"),
            );
            // A preceding effect or indirect branch can change the next word to be
            // executed.
            raw = self.fetch_instruction()?;
        }
    }
}

#[cfg(all(test, feature = "std", feature = "test-helpers"))]
mod tests;
