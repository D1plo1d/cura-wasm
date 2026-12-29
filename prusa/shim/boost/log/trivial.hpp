// PrusaSlicer's log goes nowhere: what is logged is still compiled, but never worked out.
#pragma once
#include <ostream>
#include <iomanip>
#include <string>
#include <boost/format.hpp>
#include <boost/filesystem/path.hpp>
#include <boost/shared_ptr.hpp>
namespace boost { namespace log {
struct own_nowhere { template<class T> own_nowhere &operator<<(const T &) { return *this; } own_nowhere &operator<<(std::ostream &(*)(std::ostream &)) { return *this; } };
namespace trivial { enum severity_level { trace, debug, info, warning, error, fatal }; struct own_severity { bool operator>=(severity_level) const { return false; } }; static constexpr own_severity severity{}; }
struct core { static core *get() { static core c; return &c; } void set_filter(bool) {} };
}}
#define BOOST_LOG_TRIVIAL(level) if (true) {} else ::boost::log::own_nowhere()
