### ☑️`strum`|枚举实用自动trait

  https://docs.rs/strum/latest/strum/

  使用`cargo add strum --features derive`自动添加，而且最好直接看仓库

  https://github.com/Peternator7/strum

#### 🔸`EnumString`|字符串转换
  - **自动实现****`FromStr`**  ：对于标注了`#[derive(EnumString)]`的枚举，编译器会自动为它生成`std::str::FromStr` 的实现，使得你可以直接通过字符串转换成对应的枚举变体
  - **额外生成****`TryFrom<&str>`**：在较新版本的 Rust 上，也会生成`std::convert::TryFrom<&str>` 的实现

  在具体某个变体上可以通过`#[strum(…)]`属性来定制解析行为：

|属性|说明|
|-|-|
|`serialize = "Name"`|额外指定一个可识别的字符串，与变体名同等地位。   **可在同一个变体上多次指定，以接受多个不同字符串**。|
|`to_string = "Name"`|（同`serialize`，但只影响由`ToString` 派生的反向转换）|
|`disabled`|**禁用此变体的字符串解析：**输入此变体名时会当做“找不到”返回错误，但枚举依旧可在代码中正常使用。|
|`default`|仅对“单字段元组变体”有效。当解析失败时，返回此变体，并将原始输入字符串放到该字段里。|
|`ascii_case_insensitive`|对 ASCII 字母忽略大小写。非 ASCII 字符暂不支持。|
|`serialize_all = "snake_case"`|对所有匹配规则使用某种风格转换（例如`"snake_case"`、`"kebab-case"`、`"UPPERCASE"` 等）。|
|`use_phf`（MSRV 1.46+）|使用完美哈希函数（PHF）来加速大枚举的解析速度。|
|`parse_err_ty`,`parse_err_fn`|自定义错误类型及生成错误的函数。|


  默认行为如下：

  1. **先按****`serialize`****、****`serialize_all`**** 等规则尝试匹配**
  2. **匹配到变体**→ 构造该变体，**如果该变体带有字段**，则使用`Default::default()` 初始化所有字段
  3. **都没匹配到**→ 返回`Err(strum::ParseError::VariantNotFound)`或自定义错误类型

```Rust
use std::str::FromStr;
use strum_macros::EnumString;

#[derive(Debug, PartialEq, EnumString)]
enum Color {
    Red,

    // Green 带一个命名字段 range
    // 如果匹配到 "Green"，则会创建 Color::Green { range: Default::default() }
    Green {
        range: usize,
    },

    // 为 Blue 指定两个可识别名称 "blue" 和 "b"
    // 并且它带一个单个 usize 字段，解析时用 Default::default() 填充
    #[strum(serialize = "blue", serialize = "b")]
    Blue(usize),

    // 禁用 Yellow 的解析；即使输入 "Yellow"，也会返回 Err
    #[strum(disabled)]
    Yellow,

    // 对 Black 忽略 ASCII 大小写
    #[strum(ascii_case_insensitive)]
    Black,
}

```

  对应自动生成的大致逻辑（简化版）：

```Rust
impl std::str::FromStr for Color {
    type Err = ::strum::ParseError;

    fn from_str(s: &str) -> Result<Color, Self::Err> {
        match s {
            "Red" => Ok(Color::Red),
            "Green" => Ok(Color::Green { range: Default::default() }),
            "blue" => Ok(Color::Blue(Default::default())),
            "b"    => Ok(Color::Blue(Default::default())),
            s if s.eq_ignore_ascii_case("Black") => Ok(Color::Black),
            _ => Err(::strum::ParseError::VariantNotFound),
        }
    }
}

```

#### 🔸`Display`|枚举打印
  - **自动实现****`fmt::Display`** ：自动生成`std::fmt::Display`trait 实现
  - **与****`EnumString`**** 配合** ：通常与`EnumString`（反向的从字符串到枚举）配合使用，可实现“枚举⇄字符串”的双向转换，但当枚举带字段时仅支持单向输出

  在枚举或某个变体上，可以通过`#[strum(...)]`属性定制`Display`输出，主要有：

|属性|说明|
|-|-|
|`to_string = "…”`|明确指定输出的字符串模板；如果枚举变体带字段，可以用`{}`或`{字段名}`做插值 每个变体只能有一个|
|`serialize = "…”`|为该变体提供一个或多个候选输出（可指定多次）。 **`Display`**** 会从中选最长的那一个**|
|`prefix = "…”`|（作用于枚举类型层面）为所有变体输出统一加上前缀字符串。|


  > **注意**：如果既没有`to_string`也没有`serialize`，`Display` 会直接使用枚举变体的名称（即代码中的标识符）

  **宏按以下优先级挑选输出：**

  1. **`to_string`**** 属性**：如果某个变体有`to_string="…"`，优先使用这个模板。
  2. **`serialize`**** 属性**：如果有多个`serialize="…"`，选字符串长度最长的那一个
  3. **变体名称**：没有以上属性时，直接用变体本身的名称。
  4. **`prefix`**：如果枚举类型加了`#[strum(prefix = "…")]`，会在最终输出前统一加上这个前缀

  **带字段的变体与插值**：

  - **单元变体（unit variant）**：没有字段，直接按上述规则输出常量字符串。
  - **带命名字段（struct-like）或元组字段（tuple-like）**：
      - 只有在使用`to_string="…{…}…"` 时，才支持把字段值插入到输出里。
      - 插值语法与`format!` 相同：
          - 位置参数：`{0}`、`{1}` 等对应元组字段；
          - 命名参数：`{field_name}` 对应 struct-like 字段。
      - 如果你只用了`serialize`而没有`to_string`，带字段的变体仍然按默认只输出名称，不会插值。

  > **警告**：一旦使用`to_string = "…”`插值输出，就无法保证反向的`EnumString` 能把相同字符串再解析回相同的枚举值 
— round-trip 只对纯单元变体可靠

```Rust
use strum_macros::Display;

// 带插值的 enum
#[derive(Display, Debug)]
#[strum(prefix = "color/")]
pub enum Color {
    // Red 变体，插入 sat 字段
    #[strum(to_string = "saturation is {sat}")]
    Red { sat: usize },

    // Blue 元组变体，用位置插值
    #[strum(to_string = "hue is {1}, saturation is {0}")]
    Blue(usize, usize),

    // 单元变体，用 serialize 覆盖输出
    #[strum(serialize = "redred")]
    RedUnit,

    // 不带任何属性，输出变体名称
    Green,

    // 全局前缀示例（作用于整个枚举）
    // #[strum(prefix = "clr_")]
    // Yellow  // 如果启用 prefix，则输出 "clr_Yellow"
}
```

#### 🔸`FromRepr`| 从原始整数获取枚举
  - **根据枚举的“判别值”（discriminant）来获取对应变体**  

      为枚举类型自动生成一个关联函数`fn from_repr(discriminant: usize) -> Option<YourEnum>`它接收一个整数（判别值），返回对应的枚举变体或`None`
  - **填充带数据变体的字段**  

      如果匹配到的变体带有字段（struct-like 或 tuple-like），则使用该字段类型的`Default::default()` 来填充
  - **判别值规则**
      1. 默认：第一个变体的判别值为`0`，后续变体依次加`1`
      2. 如果某个变体显式指定了判别值（如`Variant = 5`），则后续变体的默认值从这个显式值开始递增
      3. 如果在枚举上加了`#[repr(u8)]`、`#[repr(i32)]`等，宏会匹配对应的整数类型，而非默认的`usize`
  - **`const fn`**** 支持：**在 Rust 1.46 及以上版本，若枚举所有变体都**不带额外数据**，则生成的`from_repr`函数会被标为`const fn`，可在编译期调用
  - **生命周期限制** ：带有生命周期参数的枚举如`enum Foo<'a> { … }`无法使用此宏，因为生成的函数会返回一个“无界”的枚举实例，存在编译期安全性问题
  - **基本示例**

```Rust
use strum_macros::FromRepr;

#[derive(FromRepr, Debug, PartialEq)]
enum Color {
    Red,              // 判别值 0
    Green { range: usize }, // 判别值 1，字段用 Default::default() 填充
    Blue(usize),      // 判别值 2，元组字段也用 Default::default() 填充
    Yellow,           // 判别值 3
}

// 测试
assert_eq!(Some(Color::Red),    Color::from_repr(0));
assert_eq!(Some(Color::Green { range: 0 }), Color::from_repr(1));
assert_eq!(Some(Color::Blue(0)), Color::from_repr(2));
assert_eq!(Some(Color::Yellow),  Color::from_repr(3));
assert_eq!(None, Color::from_repr(4));

```
  - **自定义****`repr`****和显式判别值**：这里枚举用`#[repr(u8)]`，所以`from_repr`的输入和内部匹配都当作`u8`处理

```Rust
#[derive(FromRepr, Debug, PartialEq)]
#[repr(u8)]
enum Vehicle {
    Car   = 1,
    Truck = 3,
}

// 在 const 上下文中调用
// 因为 Number 的所有变体都不带附加数据，所以 from_repr 可作为 const fn 使用，支持编译期求值
const fn number_from_repr(d: u8) -> Option<Number> {
    Number::from_repr(d)
}

// 测试
assert_eq!(None, Vehicle::from_repr(0));      // 0 没有对应变体
assert_eq!(Some(Vehicle::Car),   Vehicle::from_repr(1));
assert_eq!(None, Vehicle::from_repr(2));      // 2 也没有
assert_eq!(Some(Vehicle::Truck), Vehicle::from_repr(3));

```

#### 🔸`AsRefStr`&`IntoStaticStr`| 获取字符串切片类型

  > **Tip**: **`AsRefStr`**返回值是`&'a str`，其中`'a` 与调用时持有枚举的引用生命周期相同；如果需要`&'static str`用`IntoStaticStr)`

  **`#[derive(AsRefStr)]`**
    - **实现****`AsRef<str>`**：宏会在你的枚举类型上自动实现`std::convert::AsRef<str>`trait，调用`your_enum.as_ref()`时，会得到一个`&str`，指向一段已经存在的静态字符串或编译期生成的字符串切片，不会产生新的堆分配。
    - **输出规则同****`Display`** ：它内部复用与`#[derive(Display)]` 相同的规则来决定返回哪段字符串
    - **生命周期** ：返回值是`&'a str`，其中`'a` 与调用时持有枚举的引用生命周期相同

  **`#[derive(IntoStaticStr)]`**

  - **实现****`From<Enum>`****和****`From<&Enum>`****到****`&'static str`**  宏生成：`impl From<YourEnum> for &'static str { … } impl<'a> From<&'a YourEnum> for &'static str { … }`，这样就能通过`.into()`快速得到一个静态生命周期的字符串切片
  - **输出规则同****`AsRefStr`****/****`Display`** 

#### 🔸`EnumIter`|从枚举创建迭代器

  遍历枚举的变体。变体上的任何其他数据都将被设置为` Default::default()`， 该宏在枚举上实现了 `strum::IntoEnumIterator`，并创建了一个名为  的新类型，它是迭代器对象。 不能在任何有生命周期约束 `<'a>` 的类型上派生 `EnumIter`，因为迭代器肯定会 创建无限制的生命周期

```Rust
// You need to bring the trait into scope to use it!
use strum::IntoEnumIterator;
use strum_macros::EnumIter;

#[derive(EnumIter, Debug, PartialEq)]
enum Color {
    Red,
    Green { range: usize },
    Blue(usize),
    Yellow,
}

// It's simple to iterate over the variants of an enum.
for color in Color::iter() {
    println!("My favorite color is {:?}", color);
}

let mut ci = Color::iter();
assert_eq!(Some(Color::Red), ci.next());
assert_eq!(Some(Color::Green {range: 0}), ci.next());
assert_eq!(Some(Color::Blue(0)), ci.next());
assert_eq!(Some(Color::Yellow), ci.next());
assert_eq!(None, ci.next());
```

#### 🔸`VariantNames` & `VariantArray`& `EnumCount`| 生成枚举的关联常量

  **`#[derive(VariantNames)]`**为枚举生成一个关联常量 `VARIANTS``: &'static [&'static str]`，保存所有变体的**名称字符串**。

  - **特性**：会应用类型层面的 `#[strum(serialize_all = "...")]`来转换名称
  - **使用场景**：需要以字符串列表的形式获取枚举所有变体名称（比如做下拉菜单、日志输出、序列化等）。

```Rust
// import the macros needed
use strum_macros::{EnumString};
// You need to import the trait, to have access to VARIANTS
use strum::VariantNames;

#[derive(Debug, EnumString, strum_macros::VariantNames)]
#[strum(serialize_all = "kebab-case")]
enum Color {
    Red,
    Blue,
    Yellow,
    RebeccaPurple,
}
assert_eq!(["red", "blue", "yellow", "rebecca-purple"], Color::VARIANTS);
```

  ---

  **`#[derive(VariantArray)]`**为**纯单元**枚举生成一个关联常量 `VARIANTS``: &'static [Self]`，保存所有变体的**枚举值**（`Op::Add`、`Op::Sub`……），

  - **限制**：枚举中**不能**有任何带字段的变体；否则不能自动派生。
  - **使用场景**：需要以枚举实例列表的形式遍历所有变体（比如实现图形计算器的所有操作符、自动测试所有情况等）。

```Rust
use strum::VariantArray as _;
use strum_macros::VariantArray;
#[derive(VariantArray, Debug, PartialEq, Eq)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
}
assert_eq!(Op::VARIANTS, &[Op::Add, Op::Sub, Op::Mul, Op::Div]);
```

  ---

  **`#[derive(EnumCountMacro)]`****则生成一个COUNT关联常量来计数**

```Rust
use strum::{EnumCount, IntoEnumIterator};
use strum_macros::{EnumCount as EnumCountMacro, EnumIter};

#[derive(Debug, EnumCount, EnumIter)]
enum Week {
    Sunday,
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
}
assert_eq!(7, Week::COUNT);
assert_eq!(Week::iter().count(), Week::COUNT);

```
