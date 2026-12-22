/* The C functions of main.cheby. Each hands its argument back. */

#include <cheby.h>

cheby_value *app_handler(cheby_value *f) { return cheby_ffi_dup(f); }

cheby_value *app_handlers(cheby_value *fs) { return cheby_ffi_dup(fs); }

/* The last element of the list, which it only borrows. */
cheby_value *app_last(cheby_value *fs) {
  size_t length = cheby_ffi_list_length(fs);
  return cheby_ffi_dup(cheby_ffi_list_get(fs, length - 1));
}
