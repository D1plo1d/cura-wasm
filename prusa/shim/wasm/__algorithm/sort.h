// GCC's order instead of LLVM's: see gnu_sort.hpp
#pragma once
#define sort llvm_sort
#include_next <__algorithm/sort.h>
#undef sort
#include "gnu_sort.hpp"
