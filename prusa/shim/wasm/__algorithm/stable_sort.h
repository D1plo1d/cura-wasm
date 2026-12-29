// GCC's order instead of LLVM's: see gnu_sort.hpp
#pragma once
#define stable_sort llvm_stable_sort
#include_next <__algorithm/stable_sort.h>
#undef stable_sort
#include "gnu_sort.hpp"
