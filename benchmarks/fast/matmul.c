#include <stdio.h>
#include <stdlib.h>

static double **empty(int n) {
    double **rows = malloc(n * sizeof(double *));
    for (int i = 0; i < n; i++) rows[i] = calloc(n, sizeof(double));
    return rows;
}

static double **make(int n, double scale) {
    double **rows = empty(n);
    for (int i = 0; i < n; i++)
        for (int j = 0; j < n; j++) rows[i][j] = scale * (i - j) * (i + j);
    return rows;
}

static double **multiply(double **a, double **b, int n) {
    double **out = empty(n);
    for (int i = 0; i < n; i++) {
        for (int j = 0; j < n; j++) {
            double total = 0.0;
            for (int k = 0; k < n; k++) total += a[i][k] * b[k][j];
            out[i][j] = total;
        }
    }
    return out;
}

int main(void) {
    int n = 300;
    double **c = multiply(make(n, 1.0 / n), make(n, 2.0 / n), n);
    printf("%.17g\n", c[n / 2][n / 2]);
}
