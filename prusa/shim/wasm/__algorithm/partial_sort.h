// GCC's order instead of LLVM's: see gnu_sort.hpp
#pragma once
#define partial_sort llvm_partial_sort
#include_next <__algorithm/partial_sort.h>
#undef partial_sort
#include "gnu_sort.hpp"
