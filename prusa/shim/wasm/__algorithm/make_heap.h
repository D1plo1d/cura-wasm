// GCC's order instead of LLVM's: see gnu_sort.hpp
#pragma once
#define make_heap llvm_make_heap
#include_next <__algorithm/make_heap.h>
#undef make_heap
#include "gnu_sort.hpp"
