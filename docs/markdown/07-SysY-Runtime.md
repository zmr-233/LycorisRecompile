# SysY 运行时库 (2022 版)

SysY 运行时库提供一系列 I/O 函数、计时函数等，用于在 SysY 程序中表达输入/输出、计时等功能需求。这些库函数无需在 SysY 程序中声明，即可在 SysY 函数中直接使用。需要指出的是：部分 SysY 库函数的参数类型会超出 SysY 支持的数据类型（如格式字符串），编译器需要能处理这些情况，将 SysY 程序中的参数正确传递给运行时库。

---

## 1. 运行时库的相关文件

大赛组委会提供如下 SysY 运行时库文件给参赛选手：

- **libsysy.a** 和 **libsysy.so**  
    分别是静态库和动态库文件（面向大赛目标平台）。后续评测统一按静态库链接进行。
- **sylib.h**  
    包含所有运行时库函数的声明。

> **注**：在 SysY 源程序中无需显式包含 `sylib.h`，由编译器自动解析和处理函数调用。

---

## 2. I/O 函数

SysY 运行时库提供一系列 I/O 函数，支持对整数、浮点数、字符以及一串整型/浮点型数组的一次性输入和输出。为便于格式控制，`putf` 这类函数可接受格式字符串。

各函数接口如下（参数可为整型、浮点型、变量或数组访问表达式）：

1. **`int getint()`**  
    输入一个整数，返回对应的整数值。  
    ```c
    int n;
    n = getint();
    ```

2. **`int getch()`**
    输入一个字符，返回该字符的 ASCII 码值。

    ```c
    int n;
    n = getch();
    ```

3. **`float getfloat()`**
    输入一个浮点数，返回对应的浮点值。

    ```c
    float n;
    n = getfloat();
    ```

4. **`int getarray(int a[])`**
    输入一串整数，第 1 个整数为后续整数个数（通过返回值返回），其余整数通过数组 `a` 返回。

    ```c
    int a[10][10];
    int n;
    n = getarray(a[0]);
    ```

5. **`int getfarray(float a[])`**
    输入一串浮点数，第 1 个整数为后续浮点数个数（通过返回值返回），其余浮点数通过数组 `a` 返回。

    ```c
    float a[10][10];
    int n;
    n = getfarray(a[0]);
    ```

6. **`void putint(int x)`**
    输出一个整数。

    ```c
    int n = 10;
    putint(n);
    putint(10);
    putint(n);
    // 输出: 101010
    ```

7. **`void putch(int c)`**
    将整数参数作为 ASCII 码输出对应字符（0–255，不检查合法性）。

    ```c
    int n = 10;
    putch(n);  // 输出换行符
    ```

8. **`void putfloat(float f)`**
    输出一个浮点数。

    ```c
    float n = 10.0;
    putfloat(n);
    putfloat(10.0);
    putfloat(n);
    // 输出: 10.00000010.0000010.000000
    ```

9. **`void putarray(int n, int a[])`**
    输出 `n` 个整数，数组元素之间用空格分隔。

    ```c
    int n = 2;
    int a[] = {2, 3};
    putarray(n, a);
    // 输出: 2: 2 3
    ```

10. **`void putfarray(int n, float a[])`**
    输出 `n` 个浮点数，数组元素之间用空格分隔。

    ```c
    int n = 2;
    float a[] = {2.0, 3.0};
    putfarray(n, a);
    // 输出: 2: 2.000000 3.000000
    ```

11. **`void putf(const char* fmt, int count, ...)`**
    第 1 个参数为格式字符串，仅支持 `%d`、`%c`、`%f`；遇普通字符原样输出，遇格式符按顺序取后续参数输出。

    ```c
    int n = 2;
    int a[] = {2, 3};
    putf("%d: %d(%c), %d(%c)", n,
            a[0], a[0]+48,
            a[1], a[1]+48);
    // 输出: 2: 2(2), 3(3)
    ```

---

## 3. 计时函数

提供 `starttime()` 与 `stoptime()`，用于对指定代码段的运行时间进行计时。可多次配对调用，程序结束时输出各段计时及总累计时间。**不支持嵌套调用**。

12. **`void starttime()`**
    开启计时器，与 `stoptime()` 配合使用。

13. **`void stoptime()`**
    停止计时器，与 `starttime()` 配合使用。结束时输出如下格式：

    ```
    Timer#序号@开始行-结束行: 时H-分M-秒S-微秒us
    ```

    **示例**：

    ```c
    void foo(int n) {
        starttime();
        for (int i = 0; i < n; i++)
            system("sleep 1");
        stoptime();
    }

    int main() {
        starttime();
        for (int i = 0; i < 3; i++)
            system("sleep 1");
        stoptime();
        foo(2);
    }
    ```

    **可能输出**：

    ```
    Timer#001@0010-0012: 0H-0M-3S-3860us
    Timer#002@0005-0007: 0H-0M-2S-2660us
    TOTAL:    0H-0M-5S-6520us
    ```
