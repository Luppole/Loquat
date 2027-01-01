#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(void) {
    int64_t n = 20000000, count = 0;
    bool *prime = malloc(n + 1);
    memset(prime, true, n + 1);
    for (int64_t i = 2; i <= n; i++) {
        if (prime[i]) {
            count++;
            for (int64_t j = i * i; j <= n; j += i) prime[j] = false;
        }
    }
    printf("%lld\n", (long long)count);
}
