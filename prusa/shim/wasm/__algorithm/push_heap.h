// GCC's order instead of LLVM's: see gnu_sort.hpp
#pragma once
#define push_heap llvm_push_heap
#include_next <__algorithm/push_heap.h>
#undef push_heap
#include "gnu_sort.hpp"
