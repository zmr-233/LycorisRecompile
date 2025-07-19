// 递归计算斐波那契数
int fib(int n) {
    if(n==0)
    {
        return 0;
    }
    else if(n==1)
    {
        return 1;
    }
    else if(n==2)
    {
        return 1;
    }
    else
    {
        return fib(n-1)+fib(n-2);
    }
}

// 计算并输出斐波那契数列前n项
void printFibSequence(int n) {
    int i = 0;
    int result[100] = {};  // 假设最多计算10项
    
    while (i < n) {
        result[i] = fib(i);
        i = i + 1;
    }
    
    putarray(n, result);
}

int main() {
    int n;
    
    // 获取用户输入
    n = getint();
    
    if (n <= 0) {
        putint(0);
        putch(10);  // 输出换行符
        return 0;
    }
    
    if (n > 10) {
        n = 10;  // 限制最大项数
    }
    
    // 开始计时
    starttime();
    
    // 计算并输出斐波那契数列
    printFibSequence(n);
    
    // 结束计时
    stoptime();
    
    return 0;
}