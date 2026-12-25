#include <stdint.h>

/*$ requires quota <= 65536 && charge <= quota;
    ensures result == quota - charge && result <= quota;
$*/
uint32_t debit_budget_c(uint32_t quota, uint32_t charge) {
    return quota - charge;
}
