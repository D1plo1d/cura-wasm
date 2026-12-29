// GCC's order instead of LLVM's: see gnu_sort.hpp
#pragma once
#define nth_element llvm_nth_element
#include_next <__algorithm/nth_element.h>
#undef nth_element
#include "gnu_sort.hpp"
