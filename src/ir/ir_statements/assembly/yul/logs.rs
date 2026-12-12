//! Lower log0..log4 to the same notification format as Solidity emit.
//! Unknown signatures retain their original topics and uninterpreted data.
use super::*;
use solang_parser::pt::YulExpression as Expr;
use Instruction::{Convert, EmitEventByName, LoadLocal, PushLiteral, StoreLocal, Substr};

fn topic_hash(expr: &Expr, state: &YulLoweringState, ctx: &LoweringContext) -> Option<[u8; 32]> {
    let value = match expr {
        Expr::HexNumberLiteral(_, raw, _) => parse_hex_bigint(raw)?,
        Expr::NumberLiteral(_, raw, exp, _) if exp.is_empty() => parse_decimal_bigint(raw)?,
        Expr::Variable(id) => {
            if state.yul_locals.contains_key(&id.name)
                || ctx.resolve_local(&id.name).is_some()
                || ctx.param_index_map.contains_key(&id.name)
            {
                return None;
            }
            let meta = ctx.state_metadata(*ctx.state_index_map.get(&id.name)?)?;
            if !meta.is_constant {
                return None;
            }
            let init = meta.initializer.as_ref()?;
            if let Expression::FunctionCall(_, function, args) = init {
                if let (Expression::Variable(id), [Expression::StringLiteral(parts)]) =
                    (function.as_ref(), args.as_slice())
                {
                    if id.name == "keccak256" {
                        use sha3::Digest;
                        return Some(sha3::Keccak256::digest(string_literal_bytes(parts)).into());
                    }
                }
            }
            match literal_from_expression(init)? {
                LiteralValue::Integer(n) => n,
                LiteralValue::ByteArray(bytes) => return bytes.try_into().ok(),
                _ => return None,
            }
        }
        _ => return literal_word(expr)?.try_into().ok(),
    };
    let (_, bytes) = value.to_bytes_be();
    let mut word = [0; 32];
    word[32usize.checked_sub(bytes.len())?..].copy_from_slice(&bytes);
    Some(word)
}

fn notification(name: &str, count: usize, out: &mut Vec<Instruction>) {
    out.push(EmitEventByName {
        name: name.into(),
        arg_count: count,
    });
}

pub(super) fn lower(
    args: &[Expr],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    let [offset, size, topics @ ..] = args else {
        return false;
    };
    let signature = topics
        .first()
        .and_then(|topic| topic_hash(topic, state, ctx))
        .and_then(|hash| {
            ctx.event_params_map
                .values()
                .find(|sig| {
                    !sig.is_anonymous
                        && sig.topic0 == hash
                        && sig.params.iter().filter(|p| p.indexed).count() + 1 == topics.len()
                })
                .cloned()
        });
    let mut raw_name = format!("Log{}", topics.len());
    while ctx.event_params_map.values().any(|s| {
        s.canonical
            .split_once('(')
            .is_some_and(|(name, _)| name == raw_name)
    }) {
        raw_name.insert(0, '_');
    }
    let name = signature
        .as_ref()
        .and_then(|s| s.canonical.split_once('('))
        .map_or(raw_name.as_str(), |(name, _)| name);
    out.push(PushLiteral(LiteralValue::String(name.as_bytes().to_vec())));
    // Evaluate the data range only once, before the topic expressions.
    if arrays::number(size, 0) && (arrays::number(offset, 0) || arrays::variable(offset).is_some())
    {
        out.push(PushLiteral(LiteralValue::ByteArray(Vec::new())));
    } else {
        if !buffers::location(offset, false, state, ctx, out)
            || !lower_yul_expression(size, state, ctx, out)
        {
            return false;
        }
        out.extend([
            Substr,
            Convert {
                target: ConvertTarget::ByteArray,
            },
        ]);
    }
    let id = ctx.next_label();
    let data = ctx.allocate_local(format!("__log_data_{id}"), None);
    out.push(StoreLocal(data));

    if let Some(sig) = &signature {
        let types: Vec<_> = sig
            .params
            .iter()
            .map(|p| p.canonical_type.clone())
            .collect();
        if native_transfer_standard(name, false, &types).is_some() {
            // The manifest declares native Transfer fields, not EVM words.
            // Read non-indexed ABI words from data in declaration order.
            if types.iter().any(|t| t == "bytes") {
                return false;
            }
            let mut pos = 0;
            let mut indexed = topics[1..].iter();
            for (i, p) in sig.params.iter().enumerate() {
                if p.indexed {
                    let Some(topic) = indexed.next() else {
                        return false;
                    };
                    if !opcodes::encode_word(topic, state, ctx, out) {
                        return false;
                    }
                } else {
                    out.extend([
                        LoadLocal(data),
                        PushLiteral(LiteralValue::int(pos)),
                        PushLiteral(LiteralValue::int(32)),
                        Substr,
                    ]);
                    pos += 32;
                }
                if i < 3 {
                    out.push(Convert {
                        target: ConvertTarget::Buffer,
                    });
                    if i < 2 {
                        out.extend([
                            PushLiteral(LiteralValue::int(12)),
                            PushLiteral(LiteralValue::int(20)),
                            Substr,
                            Instruction::Dup,
                            Instruction::ReverseItems,
                            Convert {
                                target: ConvertTarget::ByteArray,
                            },
                        ]);
                        emit_zero_address_to_null(ctx, out);
                    } else {
                        opcodes::reverse_word(out);
                    }
                } else {
                    out.push(Convert {
                        target: ConvertTarget::ByteArray,
                    });
                }
            }
            notification(name, types.len(), out);
            return true;
        }
    }
    for (idx, topic) in topics.iter().enumerate() {
        if idx == 0 {
            if let Some(sig) = &signature {
                out.push(PushLiteral(LiteralValue::ByteArray(sig.topic0.to_vec())));
                continue;
            }
        }
        if !opcodes::encode_word(topic, state, ctx, out) {
            return false;
        }
    }
    out.push(LoadLocal(data));
    notification(name, topics.len() + 1, out);
    true
}
