// GCC's order instead of LLVM's: see gnu_sort.hpp
#pragma once
#define pop_heap llvm_pop_heap
#include_next <__algorithm/pop_heap.h>
#undef pop_heap
#include "gnu_sort.hpp"
