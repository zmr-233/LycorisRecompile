### ☑️`derive-new`|结构体自动生成new()

  https://docs.rs/derive-new/latest/derive_new/

  `derive(new)` 属性会为被注解的类型生成一个新的构造函，该函数为类型中的每个字段接受一个参数，从而提供一个简单的构造器。当你的类型演进时，你可以在不修改调用方代码（即不破坏向后兼容性）的前提下，将构造器改为更复杂的实现（增删字段亦可）。它也是初始化结构体或枚举的最简洁方式。

```Rust
use derive_new::new;

#[derive(new)]
struct Bar {
    a: i32,
    b: String,
}

fn main() {
    let _ = Bar::new(42, "Hello".to_owned());
}
```

  **指定默认值**：可以通过两种方式为字段指定默认值

  1. `#[new(default)]`**从构造器参数列表中移除该字段的参数**，并使用 `Default::default()` 为其赋值；
  2. `#[new(value = "..")]`使用指定的表达式为字段初始化。

  示例：

```Rust
use derive_new::new;

#[derive(new)]
struct Foo {
    x: bool,
    #[new(value = "42")]
    y: i32,
    #[new(default)]
    z: Vec<String>,
}

fn main() {
    let _ = Foo::new(true);
}
```

  **类型转换简化**：**`#[new(into)]`**** 属性会将参数类型改为 ****`impl Into<T>`****，并通过 ****`value.into()`**** 为字段赋值**：

```Rust
#[derive(new)]
struct Foo {
    #[new(into)]
    x: String,
}

let _ = Foo::new("Hello");
```

  对于迭代器/集合，`#[new(into_iter = "T")]` 将参数类型改为 `impl IntoIterator<Item = T>`，并通过 `value``.into_iter().collect()` 为字段赋值：

```Rust
#[derive(new)]
struct Foo {
    #[new(into_iter = "bool")]
    x: Vec<bool>,
}

let _ = Foo::new([true, false]);
let _ = Foo::new(Some(true));
```

  **支持泛型**：对泛型类型也支持；特别地，`PhantomData<T>` 字段会被自动排除在参数列表之外并自动初始化：

```Rust
use derive_new::new;
use std::marker::PhantomData;

#[derive(new)]
struct Generic<'a, T: Default, P> {
    x: &'a str,
    y: PhantomData<P>,
    #[new(default)]
    z: T,
}

fn main() {
    let _ = Generic::<i32, u8>::new("Hello");
}
```

  **枚举支持**：对枚举而言，会为每个变体生成一个构造方法，方法名为驼峰转蛇形（snake case），其它针对结构体的特性同样适用于枚举变体

```Rust
use derive_new::new;

#[derive(new)]
enum Enum {
    FirstVariant,
    SecondVariant(bool, #[new(default)] u8),
    ThirdVariant { x: i32, #[new(value = "vec![1]")] y: Vec<u8> }
}

fn main() {
    let _ = Enum::new_first_variant();
    let _ = Enum::new_second_variant(true);
    let _ = Enum::new_third_variant(42);
}
```

  **设置构造函数可见性**：默认情况下，生成的构造函数为 `pub`。你可以通过 `#[new(visibility = "...")]` 属性来控制构造函数的可见性。

  1. 公有构造函数（默认）

```Rust
use derive_new::new;

#[derive(new)]
pub struct Bar {
    a: i32,
    b: String,
}

fn main() {
    let _ = Bar::new(42, "Hello".to_owned());
}
```
  2. 同一包内可见

```Rust
use derive_new::new;

#[derive(new)]
#[new(visibility = "pub(crate)")]
pub struct Bar {
    a: i32,
    b: String,
}

fn main() {
    let _ = Bar::new(42, "Hello".to_owned());
}
```
  3. 私有构造函数

```Rust
use derive_new::new;

#[derive(new)]
#[new(visibility = "")]
pub struct Bar {
    a: i32,
    b: String,
}

fn main() {
    // Bar::new 在此不可访问，因为它是私有的
    let _ = Bar::new(42, "Hello".to_owned()); // 编译错误
}
```
