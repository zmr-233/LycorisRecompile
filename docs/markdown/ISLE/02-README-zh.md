# ISLE: 指令选择/降级表达式 DSL

另见：[语言参考](./docs/language-reference.md)

## 目录

* [介绍](#介绍)
* [使用示例](#使用示例)
* [教程](#教程)
* [实现](#实现)

## 介绍

ISLE 是一个 DSL（领域特定语言），允许为编译器后端编写指令降级规则。它基于"项重写"范式，其中输入——某种形式的编译器中间表示（IR）——在概念上是一个项的树，我们有一组重写规则将其转换为另一个项的树。

这个仓库包含一个原型元编译器，将 ISLE 规则编译为生成的 Rust 代码中的指令选择器实现。生成的代码在输入上高效地进行单次遍历，并将所有规则合并到决策树中，在可能的情况下共享工作，同时尊重用户对每个规则的可配置优先级。

ISLE 语言的设计使规则既可以编译为高效的编译器后端，也可以用于编译器的形式化推理。此仓库中的编译器实现前者。后者用例是未来的工作，超出了此原型的范围，但在高层次上，规则可以被视为两种语言中值之间的简单等价关系，因此应该可以转换为形式化约束或其他逻辑规范语言。

更多详细信息和动机请参见 [BA RFC #15](https://github.com/bytecodealliance/rfcs/pull/15)。
参考文档可以在[这里](docs/language-reference.md)找到。
关于 ISLE 与 Cranelift 集成的详细信息可以在[这里](../docs/isle-integration.md)找到。

## 使用示例

构建 `islec`，ISLE 编译器：

```console
cargo build --release
```

将 `.isle` 源文件编译为 Rust 代码：

```console
target/release/islec -i isle_examples/test.isle -o isle_examples/test.rs
```

在你的 crate 中包含该 Rust 代码并编译：

```console
rustc isle_examples/test_main.rs
```

## 教程

本教程演示如何为一个简单的、类 RISC 的高级 IR 到低级、类 CISC 的机器指令定义指令选择和降级通道。它有意地与 CLIF 到 MachInst 降级有些相似，尽管它将输入和输出语言限制为仅加法、加载和常量，这样我们就可以专注于 ISLE 本身。

> 本教程的完整 ISLE 源代码可在 `isle_examples/tutorial.isle` 中找到。

ISLE 语言基于将一个项（即表达式）转换为另一个项的规则。项是有类型的，因此在我们可以编写将某种类型的项转换为另一种类型的项的规则之前，我们必须定义这些类型：

```lisp
;; 声明我们正在使用来自 Rust 的 `i32` 原始类型。
(type i32 (primitive i32))

;; 我们的高级、类 RISC 输入 IR。
(type HighLevelInst
  (enum (Add (a Value) (b Value))
        (Load (addr Value))
        (Const (c i32))))

;; 我们高级 IR 中的值是 Rust `Copy` 类型。值要么由指令定义，要么是基本块参数。
(type Value (primitive Value))

;; 我们的低级、类 CISC 机器指令。
(type LowLevelInst
  (enum (Add (mode AddrMode))
        (Load (offset i32) (addr Reg))
        (Const (c i32))))

;; 我们低级机器指令操作数的不同寻址模式。
(type AddrMode
  (enum
    ;; 两个操作数都在寄存器中。
    (RegReg (a Reg) (b Reg))
    ;; 目标/第一个操作数在寄存器中；第二个操作数在内存 `[b + offset]` 处。
    (RegMem (a Reg) (b Reg) (offset i32))
    ;; 目标/第一个操作数在寄存器中，第二个操作数是立即数。
    (RegImm (a Reg) (imm i32))))

;; 寄存器类型是 Rust `Copy` 类型。
(type Reg (primitive Reg))
```

现在我们可以开始编写一些基本的降级规则！我们声明顶级降级函数（ISLE 术语中的"构造器项"）并为其附加规则。最简单的情况是匹配高级 `Const` 指令并将其降级为低级 `Const` 指令，因为实际上没有什么转换需要做。

```lisp
;; 声明我们的顶级降级函数。我们将为降级各种 `HighLevelInst` 输入模式向此声明附加规则。
(decl lower (HighLevelInst) LowLevelInst)

;; 降级常量的简单规则。
(rule (lower (HighLevelInst.Const c))
      (LowLevelInst.Const c))
```

每个规则的形式为 `(rule <左手边> <右手边>)`。左手边（LHS）是一个*模式*，右手边（RHS）是一个*表达式*。当 LHS 模式匹配输入时，我们评估 RHS 表达式。LHS 模式可以从输入中绑定变量，然后在右手边中使用。例如，在我们的 `Const` 降级规则中，变量 `c` 从 LHS 绑定，然后在 RHS 中重用。

现在我们可以通过运行以下命令编译此代码：

```console
islec isle_examples/tutorial.isle
```

我们将得到以下输出<sup>（忽略未来任何小的代码生成更改）</sup>：

```rust
// 由 ISLE 生成。请勿编辑！
//
// 从指令选择 DSL 代码自动生成：
// - isle_examples/tutorial.isle

// [类型和 `Context` 定义因简洁而省略...]

// 作为项 lower 的内部构造器生成。
pub fn constructor_lower<C: Context>(ctx: &mut C, arg0: &HighLevelInst) -> Option<LowLevelInst> {
    let pattern0_0 = arg0;
    if let &HighLevelInst::Const { c: pattern1_0 } = pattern0_0 {
        // 规则位于 isle_examples/tutorial.isle 第 45 行。
        let expr0_0 = LowLevelInst::Const {
            c: pattern1_0,
        };
        return Some(expr0_0);
    }
    return None;
}
```

关于这个生成的 Rust 代码有几个要注意的点：

* `lower` 构造器项在生成代码中变成了 `constructor_lower` 函数。

* 函数返回 `Option<LowLevelInst>` 类型的值，当它不知道如何降级输入 `HighLevelInst` 时返回 `None`。这对于逐步将手写降级代码移植到 ISLE 很有用。

* 有一个有用的注释记录了 ISLE 源代码中定义规则的位置。目标是使 ISLE 更透明，减少魔法。

* 代码通过实现 `Context` trait 的类型进行参数化。实现此 trait 是将生成代码集成到编译器中的方式。现在这是一个空 trait；稍后会详细介绍 `Context`。

* 最后，也是最重要的，这个生成的 Rust 代码基本上就是我们手写来做同样事情的代码，除了变量名等。它检查输入是否为 `Const`，如果是，则将其转换为 `LowLevelInst::Const`。

好的，一个规则并不令人印象深刻，但为了开始编写更多规则，我们需要能够将降级指令的结果放入 `Reg` 中。这可能在内部需要做任意事情，比如更新使用计数或 Cranelift 现有的 `LowerCtx::put_input_in_reg` 为不同目标架构所做的任何其他事情。为了允许插入这种任意逻辑，ISLE 支持*外部构造器*。这些在生成的 Rust 代码中成为 `Context` trait 的方法，你可以用自定义 Rust 代码随意实现它们。

以下是我们如何声明一个外部辅助器来将值放入寄存器的方法：

```lisp
;; 声明一个外部构造器，将高级 `Value` 放入低级 `Reg`。
(decl put_in_reg (Value) Reg)
(extern constructor put_in_reg put_in_reg)
```

如果我们在 ISLE 源上重新运行 `islec`，现在不再是空的 `Context` trait，我们将得到这个 trait 定义：

```rust
pub trait Context {
    fn put_in_reg(&mut self, arg0: Value) -> (Reg,);
}
```

有了可用的 `put_in_reg` 辅助器，我们可以定义降级加载和加法的规则：

```lisp
;; 降级加法的简单规则。
(rule (lower (HighLevelInst.Add a b))
      (LowLevelInst.Add
        (AddrMode.RegReg (put_in_reg a) (put_in_reg b))))

;; 降级加载的简单规则。
(rule (lower (HighLevelInst.Load addr))
      (LowLevelInst.Load 0 (put_in_reg addr)))
```

如果我们再次将 ISLE 源编译为 Rust 代码，`lower` 的生成代码现在看起来像这样：

```rust
// 作为项 lower 的内部构造器生成。
pub fn constructor_lower<C: Context>(ctx: &mut C, arg0: &HighLevelInst) -> Option<LowLevelInst> {
    let pattern0_0 = arg0;
    match pattern0_0 {
        &HighLevelInst::Const { c: pattern1_0 } => {
            // 规则位于 isle_examples/tutorial.isle 第 45 行。
            let expr0_0 = LowLevelInst::Const {
                c: pattern1_0,
            };
            return Some(expr0_0);
        }
        &HighLevelInst::Load { addr: pattern1_0 } => {
            // 规则位于 isle_examples/tutorial.isle 第 59 行。
            let expr0_0: i32 = 0;
            let expr1_0 = C::put_in_reg(ctx, pattern1_0);
            let expr2_0 = LowLevelInst::Load {
                offset: expr0_0,
                addr: expr1_0,
            };
            return Some(expr2_0);
        }
        &HighLevelInst::Add { a: pattern1_0, b: pattern1_1 } => {
            // 规则位于 isle_examples/tutorial.isle 第 54 行。
            let expr0_0 = C::put_in_reg(ctx, pattern1_0);
            let expr1_0 = C::put_in_reg(ctx, pattern1_1);
            let expr2_0 = AddrMode::RegReg {
                a: expr0_0,
                b: expr1_0,
            };
            let expr3_0 = LowLevelInst::Add {
                mode: expr2_0,
            };
            return Some(expr3_0);
        }
        _ => {}
    }
    return None;
}
```

如你所见，我们的每个规则都被合并到一个高效的 `match` 表达式中。就像我们本来会手写的一样。在我们需要将高级操作数作为低级寄存器获取的任何地方，都有对 `Context::put_in_reg` trait 方法的调用，允许我们在实现 `Context` trait 时将值放入寄存器时挂接我们需要的任何任意逻辑。

当我们想要做诸如将加载沉入加法寻址模式之类的事情时，事情开始变得更有趣。这只有在我们的加法是加载值的唯一使用时才是理想的。此外，只有在加载和加法之间没有任何可能写入我们正在加载的相同地址的存储时，这样做才是有效的。否则，跨存储移动加载可能导致误编译，我们加载错误的值进行加法：

```text
x = load addr
store 42 -> addr
y = add x, 1

==/==>

store 42 -> addr
x = load addr
y = add x, 1
```

我们可以在*外部提取器*中编码这些类型的前提条件。提取器就像我们的常规构造器函数，但它用于 LHS 模式内，而不是 RHS 表达式，其参数和结果被翻转：它不是接受参数并产生结果，而是接受结果并（易失败地）产生参数。这允许我们为匹配代码编写自定义前提条件。

让我们通过一个具体的示例来说明这一点。以下是外部提取器的声明，用于匹配定义给定操作数 `Value` 的高级指令，以及一个将加载沉入加法的新规则：

```lisp
;; 声明一个外部提取器，用于提取定义给定操作数值的指令。
(decl inst_result (HighLevelInst) Value)
(extern extractor inst_result inst_result)

;; 将加载沉入加法的规则。
(rule (lower (HighLevelInst.Add a (inst_result (HighLevelInst.Load addr))))
      (LowLevelInst.Add
        (AddrMode.RegMem (put_in_reg a)
                         (put_in_reg addr)
                         0)))
```

注意传递给此提取器的操作数 `Value` 可能是基本块参数，在这种情况下没有这样的指令。或者在当前指令和定义给定操作数值的指令之间可能有存储或函数调用指令，在这种情况下我们希望"隐藏"指令，这样我们就不会非法地将加载沉入不应该沉入的加法中。因此，此提取器可能无法为给定的操作数 `Value` 返回指令。

如果我们再次将 ISLE 源重新编译为 Rust 代码，我们在 `Context` trait 上看到定义了一个新的 `inst_result` 方法，我们注意到它的参数和返回值与 ISLE 源中的 `decl` 相比被翻转了，因为它是一个提取器，最后它返回一个 `Option`，因为不能保证我们可以为给定的操作数 `Value` 提取定义指令：

```rust
pub trait Context {
    fn put_in_reg(&mut self, arg0: Value) -> (Reg,);
    fn inst_result(&mut self, arg0: Value) -> Option<(HighLevelInst,)>;
}
```

如果我们查看 `lower` 函数的生成代码，有一个新的嵌套情况用于将加载沉入加法，它使用 `Context::inst_result` trait 方法来查看我们的新规则是否可以应用：

```rust
// 作为项 lower 的内部构造器生成。
pub fn constructor_lower<C: Context>(ctx: &mut C, arg0: &HighLevelInst) -> Option<LowLevelInst> {
    let pattern0_0 = arg0;
    match pattern0_0 {
        &HighLevelInst::Const { c: pattern1_0 } => {
            // [...]
        }
        &HighLevelInst::Load { addr: pattern1_0 } => {
            // [...]
        }
        &HighLevelInst::Add { a: pattern1_0, b: pattern1_1 } => {
            if let Some((pattern2_0,)) = C::inst_result(ctx, pattern1_1) {
                if let &HighLevelInst::Load { addr: pattern3_0 } = &pattern2_0 {
                    // 规则位于 isle_examples/tutorial.isle 第 68 行。
                    let expr0_0 = C::put_in_reg(ctx, pattern1_0);
                    let expr1_0 = C::put_in_reg(ctx, pattern3_0);
                    let expr2_0: i32 = 0;
                    let expr3_0 = AddrMode::RegMem {
                        a: expr0_0,
                        b: expr1_0,
                        offset: expr2_0,
                    };
                    let expr4_0 = LowLevelInst::Add {
                        mode: expr3_0,
                    };
                    return Some(expr4_0);
                }
            }
            // 规则位于 isle_examples/tutorial.isle 第 54 行。
            let expr0_0 = C::put_in_reg(ctx, pattern1_0);
            let expr1_0 = C::put_in_reg(ctx, pattern1_1);
            let expr2_0 = AddrMode::RegReg {
                a: expr0_0,
                b: expr1_0,
            };
            let expr3_0 = LowLevelInst::Add {
                mode: expr2_0,
            };
            return Some(expr3_0);
        }
        _ => {}
    }
    return None;
}
```

再次，这基本上就是你本来会手写来将加载沉入加法的代码。

此时我们可以开始定义一大堆更复杂的降级规则，做诸如利用将静态偏移量折叠到加载到加法中等事情：

```lisp
;; 将具有静态偏移量的基地址加载沉入单个加法的规则。
(rule (lower (HighLevelInst.Add
               a
               (inst_result (HighLevelInst.Load
                              (inst_result (HighLevelInst.Add
                                             base
                                             (inst_result (HighLevelInst.Const offset))))))))
      (LowLevelInst.Add
        (AddrMode.RegMem (put_in_reg a)
                         (put_in_reg base)
                         offset)))

;; 将立即数沉入加法的规则。
(rule (lower (HighLevelInst.Add a (inst_result (HighLevelInst.Const c))))
      (LowLevelInst.Add
        (AddrMode.RegImm (put_in_reg a) c)))

;; 降级具有静态偏移量的基地址加载的规则。
(rule (lower (HighLevelInst.Load
               (inst_result (HighLevelInst.Add
                              base
                              (inst_result (HighLevelInst.Const offset))))))
      (LowLevelInst.Load offset (put_in_reg base)))
```

我不会在这里显示这些新规则的生成 Rust 代码，因为它开始变得有点太大了。但你可以编译 `isle_examples/tutorial.isle` 并自己验证它生成了你期望的代码。

总之，使用 ISLE 添加新的降级规则很容易。而且你仍然可以在生成的 Rust 代码中获得高效、紧凑的 `match` 表达式树，这是你本来会手写的。

## 实现

这是 `islec` 的通道和数据结构的概述：

```text
    +------------------+
    | ISLE 源代码文本   |
    +------------------+
             |
             | 词法分析
             V
         +--------+
         | 标记   |
         +--------+
             |
             | 语法分析
             V
   +----------------------+
   | 抽象语法树            |
   +----------------------+
             |
             | 语义分析
             V
+----------------------------+
| 项和类型环境               |
+----------------------------+
             |
             | Trie 构造
             V
       +-----------+
       | 项 Trie   |
       +-----------+
             |
             | 代码生成
             V
    +------------------+
    | Rust 源代码      |
    +------------------+
```

### 词法分析

词法分析将输入的 ISLE 源代码文本分解为标记流。我们的词法分析器是基于拉取的，意味着我们不会急切地构造完整的标记流。相反，我们等待请求下一个标记，此时我们延迟地对其进行词法分析。

相关源文件：

* `isle/src/lexer.rs`

### 语法分析

语法分析将标记流转换为抽象语法树（AST）。我们的解析器是一个简单的、手写的、递归下降解析器。

相关源文件：

* `isle/src/ast.rs`
* `isle/src/parser.rs`

### 语义分析

语义分析执行类型检查，确定哪些规则适用于哪些项等。它创建一个类型环境和一个项环境，我们可以在管道的其余部分使用它们来获取有关我们项的信息。

相关源文件：

* `isle/src/sema.rs`

### Trie 构造

Trie 构造阶段线性化每个规则的 LHS 模式并将它们插入到映射 LHS 模式到 RHS 表达式的 trie 中。这个 trie 是在代码生成期间将发出的决策树的骨架。

相关源文件：

* `isle/src/ir.rs`
* `isle/src/trie.rs`

### 代码生成

代码生成接受项 trie 并发出实现它的 Rust 源代码。

相关源文件：

* `isle/src/codegen.rs`