### ☑️`enum_dispatch`|将动态分发转为枚举静态分发

  https://docs.rs/enum_dispatch/

  enum_dispatch 是一个针对 Rust 动态分发`dyn Trait`场景的过程宏库，它通过将**多态调用转换为基于枚举的静态分发来避免虚表vtable查找**，从而在某些场景下能获得高达 10 倍的性能提升；使用时只需在 trait 或 enum 上添加`#[enum_dispatch]`属性，即可自动生成所有必要的 impl 代码，极大地减少boilerplate并提升运行效率

  **基本用法：**

  1. **定义 Trait**

```Rust
#[enum_dispatch]
trait State {
    fn next(self) -> Self;
}
```
  2. **声明 Enum 并标注**

```Rust
#[enum_dispatch(State)]
enum Machine {
    A(A),
    B(B),
}
```
  3. **在类型上实现 Trait**

```Rust
struct A;
struct B;
impl State for A { /* ... */ }
impl State for B { /* ... */ }
```

      上述操作会自动为 `Machine` 生成 `impl State for Machine`，并为 `A`、`B` 实现 `From<A>`、`From<B>`，简化了类型转换和调用流程

  **示例 — KnobControl**：以下示例展示如何将 `Box<dyn KnobControl>` 转为静态枚举派发：

```Rust
use enum_dispatch::enum_dispatch;

#[enum_dispatch]
trait KnobControl {
    fn set_position(&mut self, value: f64);
    fn get_value(&self) -> f64;
}

struct LinearKnob { position: f64 }
struct LogarithmicKnob { position: f64 }

impl KnobControl for LinearKnob {
    fn set_position(&mut self, v: f64) { self.position = v; }
    fn get_value(&self) -> f64 { self.position }
}

impl KnobControl for LogarithmicKnob {
    fn set_position(&mut self, v: f64) { self.position = v; }
    fn get_value(&self) -> f64 { (self.position + 1.).log2() }
}

#[enum_dispatch(KnobControl)]
enum Knob {
    LinearKnob,
    LogarithmicKnob,
}

fn main() {
    let mut knobs: Vec<Knob> = vec![
        LinearKnob { position: 0.0 }.into(),
        LogarithmicKnob { position: 1.0 }.into(),
    ];
    for knob in &mut knobs {
        knob.set_position(0.5);
        println!("{}", knob.get_value());
    }
}
```

  该示例中，`Knob` enum 会自动实现 `KnobControl`，并且 `Knob::LinearKnob.into()` 等语句由宏生成 `From` 实现，大幅简化样板代码

  #### 🔸编译器用法1

    #### 1. 异构 AST 节点的统一遍历/变换

      你可能定义了一系列 AST 节点类型，比如：

```Rust
struct Literal    { /* … */ }
struct BinaryExpr { /* … */ }
struct UnaryExpr  { /* … */ }
struct CallExpr   { /* … */ }
// 还有更多……
```

      它们都需要实现一个 `Node` Trait：

```Rust
trait Node {
    fn dump(&self);
    fn fold_constants(&mut self);
    // 还可能有 type_check, lower_to_ir 等方法
}
```

      **没有**`enum_dispatch`时，你可能会写：

```Rust
let mut nodes: Vec<Box<dyn Node>> = vec![
    Box::new(Literal { /*…*/ }),
    Box::new(BinaryExpr { /*…*/ }),
];
for node in &mut nodes {
    node.fold_constants();  // 每次调用都要一次虚表跳转
}
```

      **使用**`enum_dispatch`后：

```Rust
use enum_dispatch::enum_dispatch;

#[enum_dispatch(Node)]
enum AstNode {
    Literal,
    BinaryExpr,
    UnaryExpr,
    CallExpr,
}

impl From<Literal>    for AstNode { /* generated */ }
impl From<BinaryExpr> for AstNode { /* generated */ }
// …

let mut nodes: Vec<AstNode> = vec![
    Literal { /*…*/ }.into(),
    BinaryExpr { /*…*/ }.into(),
];
for node in &mut nodes {
    node.fold_constants();  // 静态分发，内联友好
}
```

      这样不仅去掉了虚表开销，还有利于 LLVM 更好地做内联优化。

    ---

    #### 2. 优化 Pass 管理

      假设你为不同的优化写了多个 Pass：

```Rust
struct DeadCodeElim;
struct ConstantProp;
struct InlineFunctions;
// 还有 LoopUnrolling, StrengthReduction, …  

trait Pass {
    fn run(&self, module: &mut Module);
}
```

      传统做法要么用 `Box<dyn Pass>`，要么手写一个枚举。用 `enum_dispatch`，你可以：

```Rust
#[enum_dispatch(Pass)]
enum OptimizationPass {
    DeadCodeElim,
    ConstantProp,
    InlineFunctions,
    LoopUnrolling,
    StrengthReduction,
}

let passes: Vec<OptimizationPass> = vec![
    DeadCodeElim.into(),
    ConstantProp.into(),
    InlineFunctions.into(),
];

for pass in &passes {
    pass.run(&mut my_module);
}
```

      - **好处**：Pass 调用进入 tight loop（通常在大型模块上），去掉虚表查找能显著提速。
      - **可扩展**：每新增一个 Pass，只要在 enum 上加个 variant，就自动支持，无需自己维护 match 分支。

    ---

    #### 3. IR 指令或操作码的动态选择

      在中间表示（IR）层，你可能有这样一个 Trait：

```Rust
trait Instruction {
    fn encode(&self, sink: &mut Vec<u8>);
    fn pretty_print(&self) -> String;
}
```

      以及多种具体指令类型 `Add`, `Sub`, `Load`, `Store`……你想把它们装进同一个 buffer，所以：

```Rust
#[enum_dispatch(Instruction)]
enum IrInst {
    Add,
    Sub,
    Load,
    Store,
    // ...
}

let mut code: Vec<IrInst> = Vec::new();
code.push(Add { dst, lhs, rhs }.into());
code.push(Load { dst, addr }.into());
// …
for inst in &code {
    inst.encode(&mut bytes);
}
```

      - 在 JIT 的译码、执行热路径里，这种静态分发比 dyn dispatch 快很多。
      - 对于内联小型指令，编译器常能把 `encode`、`pretty_print` 也都内联掉。

    ---

    #### 4. 不同后端（CodegenTarget）的统一接口

      假设你的编译器可输出多种目标（x86, ARM, WASM……），每个都实现了同一个 Trait：

```Rust
trait CodeGen {
    fn emit_prologue(&mut self);
    fn emit_epilogue(&mut self);
    fn emit_instr(&mut self, inst: &IrInst);
}
```

      用 `enum_dispatch`：

```Rust
#[enum_dispatch(CodeGen)]
enum Backend {
    X86_64(x86::X86_64Backend),
    Arm64(arm::Arm64Backend),
    Wasm(wasm::WasmBackend),
}

let mut backend: Backend = X86_64(x86::X86_64Backend::new()).into();
backend.emit_prologue();
// …
for inst in &instructions {
    backend.emit_instr(inst);
}
backend.emit_epilogue();
```

      - 运行时根据配置或命令行动态选后端，但内部每次调用都是静态分发。
      - 让你既能写“多态”代码，又不牺牲生成代码的性能。

    ---

    #### 5. Diagnostics / AST Visitor

      如果你用 Visitor 模式来遍历节点收集错误、做 lint：

```Rust
trait Visitor {
    fn visit_literal(&mut self, lit: &Literal);
    fn visit_binary(&mut self, bin: &BinaryExpr);
    // …
}

#[enum_dispatch(Visitor)]
enum AstVisitor {
    TypeChecker,
    LintChecker,
    BorrowChecker,
    // …
}
```

      然后把不同 Visitor 存入同一队列，统一调用：

```Rust
let mut visitors: Vec<AstVisitor> = vec![
    TypeChecker.into(),
    LintChecker.into(),
    BorrowChecker.into(),
];
for visitor in &mut visitors {
    visitor.visit_node(&node);
}
```

      同样去掉了 dyn dispatch 的代价。

  #### 🔸编译器用法2

    #### 1. 优化 Pass 管理

      你可能有一系列优化 Pass，比如死码消除 (DeadCodeElim)、常量传播 (ConstantProp)、函数内联 (InlineFunctions) 等，都实现同一个 `Pass` Trait：

```Rust
trait Pass {
    fn run(&self, module: &mut Module);
}

struct DeadCodeElim;
struct ConstantProp;
struct InlineFunctions;
// …更多 Pass

impl Pass for DeadCodeElim { /* … */ }
impl Pass for ConstantProp  { /* … */ }
impl Pass for InlineFunctions { /* … */ }
```

      ##### 传统写法

```Rust
let mut passes: Vec<Box<dyn Pass>> = vec![
    Box::new(DeadCodeElim),
    Box::new(ConstantProp),
    Box::new(InlineFunctions),
];
for pass in &passes {
    pass.run(&mut module);   // 每次都是 vtable 调用
}
```

      ##### 用 `enum_dispatch`

```Rust
use enum_dispatch::enum_dispatch;

#[enum_dispatch(Pass)]
enum OptimizationPass {
    DeadCodeElim,
    ConstantProp,
    InlineFunctions,
    // 如果有更多 Pass，直接加 Variant
}

let passes: Vec<OptimizationPass> = vec![
    DeadCodeElim.into(),
    ConstantProp.into(),
    InlineFunctions.into(),
];

for pass in &passes {
    pass.run(&mut module);   // 静态分发，编译器可内联
}
```

      - **好处**：去掉了虚表查找，Pass 热路径上往往能提速数倍；新增/删除 Pass 只要改 enum 一处，无需维护 match 分支。

    ---

    #### 2. 多后端 Codegen

      假设你支持多个目标后端（x86\_64、ARM、WASM …），每个后端都实现了相同接口：

```Rust
trait CodeGen {
    fn emit_prologue(&mut self);
    fn emit_epilogue(&mut self);
    fn emit_instr(&mut self, inst: &IrInst);
}

struct X86_64Backend { /* … */ }
struct ArmBackend  { /* … */ }
struct WasmBackend { /* … */ }

impl CodeGen for X86_64Backend { /* … */ }
impl CodeGen for ArmBackend    { /* … */ }
impl CodeGen for WasmBackend   { /* … */ }
```

      用 `enum_dispatch`，你可以：

```Rust
#[enum_dispatch(CodeGen)]
enum Backend {
    X86_64Backend,
    ArmBackend,
    WasmBackend,
}

let mut backend: Backend = X86_64Backend::new().into();
backend.emit_prologue();
for inst in &instructions {
    backend.emit_instr(inst);
}
backend.emit_epilogue();
```

      - **动态选后端**：启动时解析命令行，然后把对应 backend 转成 enum；后续所有调用都静态分发，无额外开销。

    ---

    #### 3. 诊断 & 日志输出

      不同的诊断器（console、file、JSON、LSP）都要实现同一套接口：

```Rust
trait DiagnosticSink {
    fn error(&self, msg: &str, loc: Location);
    fn warning(&self, msg: &str, loc: Location);
}

struct ConsoleSink;
struct FileSink;
struct JsonSink;
// …其他 Sink

impl DiagnosticSink for ConsoleSink { /* … */ }
impl DiagnosticSink for FileSink    { /* … */ }
impl DiagnosticSink for JsonSink    { /* … */ }
```

```Rust
#[enum_dispatch(DiagnosticSink)]
enum Sink {
    ConsoleSink,
    FileSink,
    JsonSink,
}

fn report_all<S: DiagnosticSink>(sink: &S, errors: &[Error]) {
    for err in errors {
        sink.error(&err.msg, err.loc);
    }
}

// 运行时只存一个 `Vec<Sink>`，无需在调用处 match
```

    ---

    #### 4. AST/IR Visitor 模式

      如果你对 AST 或 IR 做多种遍历（类型检查、借用检查、Lint、代码覆盖收集……），可以把它们都抽象成同一个 `Visitor` Trait：

```Rust
trait Visitor {
    fn visit_literal(&mut self, lit: &Literal);
    fn visit_binary(&mut self, bin: &BinaryExpr);
    // …
}

struct TypeChecker;
struct LintChecker;
struct BorrowChecker;
// …

impl Visitor for TypeChecker    { /* … */ }
impl Visitor for LintChecker    { /* … */ }
impl Visitor for BorrowChecker  { /* … */ }
```

```Rust
#[enum_dispatch(Visitor)]
enum AstVisitor {
    TypeChecker,
    LintChecker,
    BorrowChecker,
}

let mut visitors: Vec<AstVisitor> =
    vec![TypeChecker.into(), LintChecker.into(), BorrowChecker.into()];

for visitor in &mut visitors {
    visitor.visit(node);   // 静态分发所有 visit_* 方法
}
```

    ---

    #### 5. 运行时值（Value）处理

      编译器前端或解释器里，可能有不同的运行时 Value：

```Rust
trait ValueOps {
    fn add(&self, other: &Self) -> Self;
    fn to_string(&self) -> String;
}

struct IntValue(i64);
struct FloatValue(f64);
struct StrValue(String);
// …

impl ValueOps for IntValue   { /* … */ }
impl ValueOps for FloatValue { /* … */ }
impl ValueOps for StrValue   { /* … */ }
```

```Rust
#[enum_dispatch(ValueOps)]
enum RuntimeValue {
    IntValue,
    FloatValue,
    StrValue,
    // …
}

let v1: RuntimeValue = IntValue(42).into();
let v2: RuntimeValue = FloatValue(3.14).into();
let sum = v1.add(&v2);         // 静态分发到对应 impl
```
