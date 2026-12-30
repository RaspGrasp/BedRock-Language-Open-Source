#[derive(Debug, Clone, PartialEq)]
pub enum TypeKind {
    U8,
    U16,
    U32,
    U64,
    I8,
    I16,
    I32,
    I64,
    Bool,
    Unknown,
}

impl TypeKind {
    pub fn max_value(&self) -> u64 {
        match self {
            TypeKind::U8      => 255,
            TypeKind::U16     => 65535,
            TypeKind::U32     => 4294967295,
            TypeKind::U64     => u64::MAX,
            TypeKind::I8      => 127,
            TypeKind::I16     => 32767,
            TypeKind::I32     => 2147483647,
            TypeKind::I64     => i64::MAX as u64,
            TypeKind::Bool    => 1,
            TypeKind::Unknown => 4294967295,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            TypeKind::U8      => "u8",
            TypeKind::U16     => "u16",
            TypeKind::U32     => "u32",
            TypeKind::U64     => "u64",
            TypeKind::I8      => "i8",
            TypeKind::I16     => "i16",
            TypeKind::I32     => "i32",
            TypeKind::I64     => "i64",
            TypeKind::Bool    => "bool",
            TypeKind::Unknown => "u32",
        }
    }
}

#[derive(Debug, Clone)]
pub enum Statement {
    Let(String, Expression, TypeKind),
    Root(String, Expression, TypeKind),
    Bnw(String),
    Assignment(String, Expression),
    ArrayAssign(String, Expression, Expression),
    Loop(Vec<Statement>),
    While(Expression, Vec<Statement>),
    If(Expression, Vec<Statement>, Option<Vec<Statement>>),
    FunctionDefine(String, Vec<(String, TypeKind)>, Vec<Statement>, TypeKind),
    Call(String, Vec<Expression>),
    Return(Option<Expression>),
    Asm(String),
    Outb(Expression, Expression),
    Outw(Expression, Expression),
    Jump(Expression),
    Interrupt(Expression),
    Poke(Expression, Expression),
    Break,
    CallPtr(Expression),
    ArrayDefine(String, Vec<u64>, TypeKind),
    StringDefine(String, String),
    StructDefine(String, Vec<(String, TypeKind)>),
    StructInstance(String, String), 
    IntHandler(String, Vec<Statement>),
    IntEnable(Expression, String),
    IntDisable,
    SaveContext(String),
    RestoreContext(String),
    UserEnter(Expression, Expression, Expression, Expression),
    SetCr3(Expression),
}

#[derive(Debug, Clone)]
pub enum Expression {
    Number(u64, TypeKind),
    Variable(String),
    BinaryOp(Box<Expression>, String, Box<Expression>),
    WaitKey,
    Inb(Box<Expression>),
    Cr2,
    Inw(Box<Expression>),
    Peek(Box<Expression>),
    Call(String, Vec<Expression>),
    ArrayAccess(String, Box<Expression>),
    FieldAccess(String, String),
    FieldAssign(String, String, Box<Expression>),
    AddressOf(String),
    Syscall(Vec<Expression>),
    Cast(Box<Expression>, TypeKind),
}

/// Rewrite every `expr as T` into the plain arithmetic that means the same
/// thing on a 32-bit word, so all three backends and the IR compile casts
/// with the operators they already have.
///
///   as u8  -> (e & 255)          as u16 -> (e & 65535)
///   as i8  -> ((e & 255) ^ 128) - 128
///   as i16 -> ((e & 65535) ^ 32768) - 32768
///   as u32 / as i32 -> (e + 0)
pub fn desugar_casts(program: Vec<Statement>) -> Vec<Statement> {
    program.into_iter().map(desugar_stmt).collect()
}

fn bin(l: Expression, op: &str, r: Expression) -> Expression {
    Expression::BinaryOp(Box::new(l), op.to_string(), Box::new(r))
}

fn num(n: u64) -> Expression {
    Expression::Number(n, TypeKind::Unknown)
}

pub fn desugar_expr(e: Expression) -> Expression {
    match e {
        Expression::Cast(inner, kind) => {
            let v = desugar_expr(*inner);
            match kind {
                TypeKind::U8 => bin(v, "&", num(255)),
                TypeKind::U16 => bin(v, "&", num(65535)),
                TypeKind::I8 => bin(bin(bin(v, "&", num(255)), "^", num(128)),
                                    "-", num(128)),
                TypeKind::I16 => bin(bin(bin(v, "&", num(65535)), "^", num(32768)),
                                     "-", num(32768)),
                _ => bin(v, "+", num(0)),
            }
        }
        Expression::BinaryOp(l, op, r) => {
            Expression::BinaryOp(Box::new(desugar_expr(*l)), op, Box::new(desugar_expr(*r)))
        }
        Expression::Call(n, args) => {
            Expression::Call(n, args.into_iter().map(desugar_expr).collect())
        }
        Expression::Peek(x) => Expression::Peek(Box::new(desugar_expr(*x))),
        Expression::Inb(x) => Expression::Inb(Box::new(desugar_expr(*x))),
        Expression::Syscall(args) => {
            Expression::Syscall(args.into_iter().map(desugar_expr).collect())
        }
        Expression::ArrayAccess(n, i) => {
            Expression::ArrayAccess(n, Box::new(desugar_expr(*i)))
        }
        Expression::FieldAssign(a, b, v) => {
            Expression::FieldAssign(a, b, Box::new(desugar_expr(*v)))
        }
        other => other,
    }
}

fn desugar_stmt(s: Statement) -> Statement {
    match s {
        Statement::Let(n, e, k) => Statement::Let(n, desugar_expr(e), k),
        Statement::Root(n, e, k) => Statement::Root(n, desugar_expr(e), k),
        Statement::Assignment(n, e) => Statement::Assignment(n, desugar_expr(e)),
        Statement::ArrayAssign(n, i, v) => {
            Statement::ArrayAssign(n, desugar_expr(i), desugar_expr(v))
        }
        Statement::Loop(b) => Statement::Loop(desugar_casts(b)),
        Statement::While(c, b) => Statement::While(desugar_expr(c), desugar_casts(b)),
        Statement::If(c, a, b) => Statement::If(
            desugar_expr(c),
            desugar_casts(a),
            b.map(desugar_casts),
        ),
        Statement::FunctionDefine(n, p, b, r) => {
            Statement::FunctionDefine(n, p, desugar_casts(b), r)
        }
        Statement::Call(n, a) => {
            Statement::Call(n, a.into_iter().map(desugar_expr).collect())
        }
        Statement::Return(Some(e)) => Statement::Return(Some(desugar_expr(e))),
        Statement::Outb(a, b) => Statement::Outb(desugar_expr(a), desugar_expr(b)),
        Statement::Poke(a, b) => Statement::Poke(desugar_expr(a), desugar_expr(b)),
        Statement::IntEnable(e, n) => Statement::IntEnable(desugar_expr(e), n),
        Statement::IntHandler(n, b) => Statement::IntHandler(n, desugar_casts(b)),
        Statement::ArrayDefine(n, v, k) => Statement::ArrayDefine(n, v, k),
        Statement::StructInstance(n, s) => Statement::StructInstance(n, s),
        other => other,
    }
}