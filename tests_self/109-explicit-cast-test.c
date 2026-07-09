// 测试显式类型转换
// 这个文件用C语言语法，来展示我们期望支持的类型转换

int main() {
    // Int32 -> Float32
    int i = 42;
    float f = (float)i;  // 应该生成 FcvtSW 指令
    
    // Float32 -> Int32  
    float pi = 3.14159;
    int truncated = (int)pi;  // 应该生成 FcvtWS 指令，结果为3
    
    // Bool -> Int32
    int condition = (5 > 3);  // bool转int，应该是1
    
    // 同类型转换
    int x = 100;
    int y = (int)x;  // 应该直接传递，不需要转换指令
    
    return 0;
}