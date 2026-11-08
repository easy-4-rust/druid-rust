use super::*;

/// 返回 FROM 子句中全部表连接的引用。
pub(crate) fn tables_of(from: &FromTable) -> &[sqlparser::ast::TableWithJoins] {
    match from {
        FromTable::WithFromKeyword(tables) | FromTable::WithoutKeyword(tables) => tables,
    }
}

pub(crate) fn from_has_join(from: &FromTable) -> bool {
    let tables = match from {
        FromTable::WithFromKeyword(tables) | FromTable::WithoutKeyword(tables) => tables,
    };
    tables.iter().any(|table| !table.joins.is_empty())
}

pub(crate) fn comment_is_accepted_after(token: &Token) -> bool {
    let Token::Word(word) = token else {
        return false;
    };
    if word.quote_style.is_some() {
        return false;
    }
    matches!(
        word.value.to_ascii_uppercase().as_str(),
        "SELECT"
            | "INSERT"
            | "DELETE"
            | "UPDATE"
            | "TRUNCATE"
            | "SET"
            | "CREATE"
            | "ALTER"
            | "DROP"
            | "SHOW"
            | "REPLACE"
    )
}

pub(crate) fn is_number_literal(expression: &Expr) -> bool {
    matches!(expression, Expr::Value(Value::Number(_, _)))
}

pub(crate) fn simple_name(name: &ObjectName) -> String {
    name.0
        .last()
        .map(|identifier| {
            identifier
                .value
                .trim_matches(['`', '"', '[', ']'])
                .to_lowercase()
        })
        .unwrap_or_default()
}

pub(crate) fn split_boolean_and<'a>(expression: &'a Expr, conditions: &mut Vec<&'a Expr>) {
    match expression {
        Expr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        } => {
            split_boolean_and(left, conditions);
            split_boolean_and(right, conditions);
        }
        Expr::Nested(expression) => split_boolean_and(expression, conditions),
        _ => conditions.push(expression),
    }
}

/// 按 OR 展开条件链；对应 Java `SQLBinaryOpExpr#split`（BooleanOr 分组）。
pub(crate) fn split_boolean_or<'a>(expression: &'a Expr, conditions: &mut Vec<&'a Expr>) {
    match expression {
        Expr::BinaryOp {
            left,
            op: BinaryOperator::Or,
            right,
        } => {
            split_boolean_or(left, conditions);
            split_boolean_or(right, conditions);
        }
        Expr::Nested(expression) => split_boolean_or(expression, conditions),
        _ => conditions.push(expression),
    }
}

pub(crate) fn expression_contains_column(expression: &Expr, column_name: &str) -> bool {
    let mut found = false;
    let _: ControlFlow<()> = visit_expressions(expression, |candidate| {
        if expression_is_column(candidate, column_name) {
            found = true;
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    found
}

pub(crate) fn expression_is_column(expression: &Expr, column_name: &str) -> bool {
    match expression {
        Expr::Identifier(identifier) => identifier.value.eq_ignore_ascii_case(column_name),
        Expr::CompoundIdentifier(identifiers) => identifiers
            .last()
            .is_some_and(|identifier| identifier.value.eq_ignore_ascii_case(column_name)),
        _ => false,
    }
}

pub(crate) fn is_literal_or_placeholder(expression: &Expr) -> bool {
    matches!(expression, Expr::Value(_))
}

pub(crate) fn placeholder_indices(statement: &Statement) -> HashMap<usize, usize> {
    let mut indices = HashMap::new();
    let mut occurrence = 0_usize;
    let _: ControlFlow<()> = visit_expressions(statement, |expression| {
        if let Expr::Value(Value::Placeholder(placeholder)) = expression {
            occurrence += 1;
            let index = explicit_parameter_index(placeholder).unwrap_or(occurrence);
            indices.insert(std::ptr::from_ref::<Expr>(expression) as usize, index);
        }
        ControlFlow::Continue(())
    });
    indices
}

pub(crate) fn expression_parameter_index(
    expression: &Expr,
    placeholder_indices: &HashMap<usize, usize>,
) -> Option<usize> {
    if !matches!(expression, Expr::Value(Value::Placeholder(_))) {
        return None;
    }
    placeholder_indices
        .get(&(std::ptr::from_ref::<Expr>(expression) as usize))
        .copied()
        .or_else(|| {
            let Expr::Value(Value::Placeholder(placeholder)) = expression else {
                return None;
            };
            explicit_parameter_index(placeholder)
        })
}

pub(crate) fn explicit_parameter_index(placeholder: &str) -> Option<usize> {
    placeholder
        .strip_prefix('$')
        .or_else(|| placeholder.strip_prefix('?'))
        .filter(|value| !value.is_empty())
        .and_then(|value| value.parse::<usize>().ok())
}

pub(crate) fn is_zero_literal(expression: &Expr) -> bool {
    matches!(expression, Expr::Value(Value::Number(value, _)) if value == "0")
}

/// 判定条件表达式整体是否恒真（整个条件求值为 TRUE）。
///
/// 对应 Java `WallVisitorUtils` 的 whole-condition 路径：
/// `checkSelect/checkHaving/checkDelete/checkUpdate` 中
/// `Boolean.TRUE.equals(getConditionValue(visitor, x, ...))` 且
/// `isSimpleConstExpr(x)` 成立时产生 `ErrorCode.ALWAYS_TRUE` 违规。
/// Rust 侧 `Parser::parse_sql` 要求词法流完整消费（等价 Java
/// `lexer.isEOF()`，即 `sqlEndOfComment` 门控在可解析输入上恒成立），
/// 故只需复用常量求值器。对应缺陷：sql_42_defects D1。
pub(crate) fn is_always_true(expression: &Expr) -> bool {
    const_bool_value(expression) == Some(true)
}

/// 求常量条件表达式的布尔值；非常量返回 `None`。
///
/// 对应 Java `WallVisitorUtils#getValue(WallVisitor, SQLExpr)` 的常量子集：
/// - `getValue_and`：AND 链任一成员为假 → FALSE，全部为真 → TRUE，否则 None；
/// - `getValue_or`：OR 链任一成员为真 → TRUE（短路），全部为假 → FALSE；
/// - `getValue(SQLBinaryOpExpr)`：SQLName 与 SQLName 同名比较，
///   Equality/Like → TRUE，NotEqual/大小比较/NotLike → FALSE；
/// - `SQLValuableExpr` 两侧相等性按 `SQLEvalVisitorUtils#eq` 判定。
pub(crate) fn const_bool_value(expression: &Expr) -> Option<bool> {
    match expression {
        Expr::Value(Value::Boolean(value)) => Some(*value),
        Expr::Value(Value::Number(value, _)) => value.parse::<f64>().ok().map(|n| n != 0.0),
        Expr::Nested(expression) => const_bool_value(expression),
        Expr::BinaryOp {
            op: BinaryOperator::Or,
            ..
        } => {
            // 对应 Java getValue_or：从任一成员为 TRUE 短路返回；全部为 FALSE
            // 才返回 FALSE；存在无法求值的成员则整体不可判定。
            let mut parts = Vec::new();
            split_boolean_or(expression, &mut parts);
            let mut false_count = 0_usize;
            for part in &parts {
                match const_bool_value(part) {
                    Some(true) => return Some(true),
                    Some(false) => false_count += 1,
                    None => {}
                }
            }
            (false_count == parts.len()).then_some(false)
        }
        Expr::BinaryOp {
            op: BinaryOperator::And,
            ..
        } => {
            // 对应 Java getValue_and：任一成员为 FALSE 整体为假；全部为真才为真。
            let mut parts = Vec::new();
            split_boolean_and(expression, &mut parts);
            let mut true_count = 0_usize;
            for part in &parts {
                match const_bool_value(part) {
                    Some(false) => return Some(false),
                    Some(true) => true_count += 1,
                    None => {}
                }
            }
            (true_count == parts.len()).then_some(true)
        }
        Expr::BinaryOp { left, op, right } => comparison_bool_value(left, op, right),
        // Java `getValue(SQLBinaryOpExpr)`：Name LIKE 同名 Name → TRUE。
        Expr::Like {
            negated: false,
            expr,
            pattern,
            ..
        } if name_equals_name(expr, pattern) == Some(true) => Some(true),
        _ => None,
    }
}

/// 对应 Java `getValue(SQLBinaryOpExpr)` 的比较语义：同名 Name 比较
/// （Equality/Like → TRUE，其余比较 → FALSE），否则按常量标量相等性判定。
fn comparison_bool_value(left: &Expr, op: &BinaryOperator, right: &Expr) -> Option<bool> {
    // Java：`x.getLeft() instanceof SQLName && x.getRight() instanceof SQLName`
    // 且 toString 忽略大小写相等时按运算符直判。
    if let Some(same_name) = name_equals_name(left, right) {
        return match op {
            BinaryOperator::Eq => Some(same_name),
            BinaryOperator::NotEq
            | BinaryOperator::Gt
            | BinaryOperator::GtEq
            | BinaryOperator::Lt
            | BinaryOperator::LtEq => Some(!same_name),
            _ => None,
        };
    }
    match op {
        BinaryOperator::Eq => match (const_scalar(left), const_scalar(right)) {
            (Some(left), Some(right)) => Some(left == right),
            _ => None,
        },
        BinaryOperator::NotEq => match (const_scalar(left), const_scalar(right)) {
            (Some(left), Some(right)) => Some(left != right),
            _ => None,
        },
        _ => None,
    }
}

/// 判断两个表达式是否为同名 Name（标识符/限定标识符），对应 Java
/// `SQLName` 的 `toString` 忽略大小写比较；不同名或非 Name 返回 `None`。
fn name_equals_name(left: &Expr, right: &Expr) -> Option<bool> {
    let left = name_text(left)?;
    let right = name_text(right)?;
    Some(left.eq_ignore_ascii_case(&right))
}

/// 提取 Java `SQLName` 对应的表达式文本（Identifier / CompoundIdentifier）。
fn name_text(expression: &Expr) -> Option<String> {
    match expression {
        Expr::Identifier(identifier) => Some(identifier.value.clone()),
        Expr::CompoundIdentifier(identifiers) => Some(
            identifiers
                .iter()
                .map(|identifier| identifier.value.clone())
                .collect::<Vec<_>>()
                .join("."),
        ),
        _ => None,
    }
}

pub(crate) fn const_scalar(expression: &Expr) -> Option<Value> {
    match expression {
        Expr::Value(
            value @ (Value::Boolean(_)
            | Value::Number(_, _)
            | Value::SingleQuotedString(_)
            | Value::DoubleQuotedString(_)),
        ) => Some(value.clone()),
        Expr::Nested(expression) => const_scalar(expression),
        _ => None,
    }
}

/// 判断表达式是否为纯常量（字面量或常量的算术组合）。
pub(crate) fn is_const_expr(expression: &Expr) -> bool {
    match expression {
        Expr::Value(
            Value::Boolean(_)
            | Value::Number(_, _)
            | Value::SingleQuotedString(_)
            | Value::DoubleQuotedString(_),
        ) => true,
        Expr::Nested(expression) => is_const_expr(expression),
        Expr::BinaryOp { left, right, .. } => is_const_expr(left) && is_const_expr(right),
        _ => false,
    }
}

pub(crate) fn is_const_bool_true_expr(expression: &Expr) -> bool {
    const_bool_value(expression) == Some(true)
}

pub(crate) fn contains_disallowed_comment(sql: &str, hint_allow: bool) -> bool {
    let bytes = sql.as_bytes();
    let mut index = 0;
    let mut quote = None;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(active_quote) = quote {
            if byte == active_quote {
                if index + 1 < bytes.len() && bytes[index + 1] == active_quote {
                    index += 2;
                    continue;
                }
                quote = None;
            } else if byte == b'\\' {
                index = (index + 2).min(bytes.len());
                continue;
            }
            index += 1;
            continue;
        }
        if matches!(byte, b'\'' | b'"' | b'`') {
            quote = Some(byte);
            index += 1;
            continue;
        }
        if byte == b'-' && bytes.get(index + 1) == Some(&b'-') {
            return true;
        }
        if byte == b'#' {
            return true;
        }
        if byte == b'/' && bytes.get(index + 1) == Some(&b'*') {
            let hint = bytes.get(index + 2) == Some(&b'+');
            if !hint || !hint_allow {
                return true;
            }
            index += 2;
            continue;
        }
        index += 1;
    }
    false
}
