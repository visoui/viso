#include <stdio.h>
#include "local.h"
#define MAX(a, b) ((a) > (b) ? (a) : (b))

/** Documented. */
typedef struct Node {
    int value;
    struct Node *next;
} Node;

static const char *name = "c\tstring";

int main(int argc, char **argv) {
    unsigned long n = 42UL;
    double d = 3.14e-2;
    char c = 'a';
    /* a block
       comment */
    if (argc > 1 && argv[1] != NULL) {
        printf("%s %d\n", name, MAX(1, 2));
    }
    return 0; // done
}
