// GCC's order instead of LLVM's: see gnu_sort.hpp
#pragma once
#define sort_heap llvm_sort_heap
#include_next <__algorithm/sort_heap.h>
#undef sort_heap
#include "gnu_sort.hpp"
