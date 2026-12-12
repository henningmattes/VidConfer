// Fallbacks for vectorized MSVC STL helpers that LiveKit's prebuilt libwebrtc.lib
// (built against the Visual Studio 2022 17.14 STL headers) references, but that the static
// C++ runtime of older toolsets (here MSVC 14.39 / VS 17.9) does not export.
//
// Each helper is defined under a private name and announced with /ALTERNATENAME. The linker
// uses a fallback only if the real symbol stays unresolved, so with a current toolset the
// runtime's own (SIMD) implementation wins and nothing here is used.
//
// Signatures follow microsoft/STL tag vs-2022-17.14 (stl/inc/xutility, xmemory, algorithm,
// bitset, __msvc_string_view.hpp). The semantics are the scalar ones of the generic
// algorithms the helpers replace (std::search, std::find_end, std::remove, ...).
#include <cstddef>
#include <cstdint>
#include <cstring>

namespace {
struct MinMax {
  const void* min;
  const void* max;
};

template <class T>
const T* search(const T* first1, const T* last1, const T* first2, size_t count2) {
  if (count2 == 0) return first1;
  const size_t length = static_cast<size_t>(last1 - first1);
  if (count2 > length) return last1;
  for (const T* it = first1; it + count2 <= last1; ++it) {
    if (std::memcmp(it, first2, count2 * sizeof(T)) == 0) return it;
  }
  return last1;
}

template <class T>
const T* find_end(const T* first1, const T* last1, const T* first2, size_t count2) {
  if (count2 == 0) return last1;
  const size_t length = static_cast<size_t>(last1 - first1);
  if (count2 > length) return last1;
  for (const T* it = last1 - count2;; --it) {
    if (std::memcmp(it, first2, count2 * sizeof(T)) == 0) return it;
    if (it == first1) break;
  }
  return last1;
}

template <class T>
void* remove(void* first_v, void* last_v, T value) {
  T* first = static_cast<T*>(first_v);
  T* const last = static_cast<T*>(last_v);
  T* out = first;
  for (; first != last; ++first) {
    if (!(*first == value)) *out++ = *first;
  }
  return out;
}

template <class T>
T max_value(const void* first_v, const void* last_v) {
  const T* first = static_cast<const T*>(first_v);
  const T* const last = static_cast<const T*>(last_v);
  T best = *first;
  for (++first; first != last; ++first)
    if (best < *first) best = *first;
  return best;
}

template <class T>
T min_value(const void* first_v, const void* last_v) {
  const T* first = static_cast<const T*>(first_v);
  const T* const last = static_cast<const T*>(last_v);
  T best = *first;
  for (++first; first != last; ++first)
    if (*first < best) best = *first;
  return best;
}
}  // namespace

extern "C" {

const void* __stdcall vidconfer_compat__std_search_1(const void* first1, const void* last1,
                                                     const void* first2, size_t count2) noexcept {
  return search(static_cast<const uint8_t*>(first1), static_cast<const uint8_t*>(last1),
                static_cast<const uint8_t*>(first2), count2);
}

const void* __stdcall vidconfer_compat__std_find_end_1(const void* first1, const void* last1,
                                                       const void* first2, size_t count2) noexcept {
  return find_end(static_cast<const uint8_t*>(first1), static_cast<const uint8_t*>(last1),
                  static_cast<const uint8_t*>(first2), count2);
}

const void* __stdcall vidconfer_compat__std_find_end_2(const void* first1, const void* last1,
                                                       const void* first2, size_t count2) noexcept {
  return find_end(static_cast<const uint16_t*>(first1), static_cast<const uint16_t*>(last1),
                  static_cast<const uint16_t*>(first2), count2);
}

// std::basic_string_view::find_first_of for 1-byte characters; npos if nothing matches.
size_t __stdcall vidconfer_compat__std_find_first_of_trivial_pos_1(const void* haystack,
                                                                   size_t haystack_length,
                                                                   const void* needle,
                                                                   size_t needle_length) noexcept {
  const uint8_t* h = static_cast<const uint8_t*>(haystack);
  const uint8_t* n = static_cast<const uint8_t*>(needle);
  bool member[256] = {};
  for (size_t i = 0; i < needle_length; ++i) member[n[i]] = true;
  for (size_t i = 0; i < haystack_length; ++i)
    if (member[h[i]]) return i;
  return static_cast<size_t>(-1);
}

// bitset::to_string: the most significant bit comes first.
void __stdcall vidconfer_compat__std_bitset_to_string_1(char* dest, const void* src,
                                                        size_t size_bits, char elem0,
                                                        char elem1) noexcept {
  const uint8_t* bytes = static_cast<const uint8_t*>(src);
  for (size_t pos = 0; pos < size_bits; ++pos) {
    const size_t bit = size_bits - 1 - pos;
    dest[pos] = (bytes[bit / 8] >> (bit % 8)) & 1 ? elem1 : elem0;
  }
}

void* __stdcall vidconfer_compat__std_remove_2(void* first, void* last, uint16_t value) noexcept {
  return remove<uint16_t>(first, last, value);
}

void* __stdcall vidconfer_compat__std_remove_8(void* first, void* last, uint64_t value) noexcept {
  return remove<uint64_t>(first, last, value);
}

int64_t __stdcall vidconfer_compat__std_max_8i(const void* first, const void* last) noexcept {
  return max_value<int64_t>(first, last);
}

uint64_t __stdcall vidconfer_compat__std_max_8u(const void* first, const void* last) noexcept {
  return max_value<uint64_t>(first, last);
}

uint64_t __stdcall vidconfer_compat__std_min_8u(const void* first, const void* last) noexcept {
  return min_value<uint64_t>(first, last);
}

// std::min_element / std::max_element on float: the first smallest / first largest element.
const void* __stdcall vidconfer_compat__std_min_element_f(const void* first_v, const void* last_v,
                                                          bool) noexcept {
  const float* first = static_cast<const float*>(first_v);
  const float* const last = static_cast<const float*>(last_v);
  const float* best = first;
  if (first != last)
    for (++first; first != last; ++first)
      if (*first < *best) best = first;
  return best;
}

const void* __stdcall vidconfer_compat__std_max_element_f(const void* first_v, const void* last_v,
                                                          bool) noexcept {
  const float* first = static_cast<const float*>(first_v);
  const float* const last = static_cast<const float*>(last_v);
  const float* best = first;
  if (first != last)
    for (++first; first != last; ++first)
      if (*best < *first) best = first;
  return best;
}

// std::minmax_element: the first smallest and the last largest element.
MinMax __stdcall vidconfer_compat__std_minmax_element_f(const void* first_v, const void* last_v,
                                                        bool) noexcept {
  const float* first = static_cast<const float*>(first_v);
  const float* const last = static_cast<const float*>(last_v);
  MinMax result{first, first};
  if (first == last) return result;
  const float* min = first;
  const float* max = first;
  for (++first; first != last; ++first) {
    if (*first < *min) min = first;
    if (!(*first < *max)) max = first;
  }
  return MinMax{min, max};
}

}  // extern "C"

#define VIDCONFER_ALTERNATE(name) \
  __pragma(comment(linker, "/alternatename:" #name "=vidconfer_compat" #name))

VIDCONFER_ALTERNATE(__std_search_1)
VIDCONFER_ALTERNATE(__std_find_end_1)
VIDCONFER_ALTERNATE(__std_find_end_2)
VIDCONFER_ALTERNATE(__std_find_first_of_trivial_pos_1)
VIDCONFER_ALTERNATE(__std_bitset_to_string_1)
VIDCONFER_ALTERNATE(__std_remove_2)
VIDCONFER_ALTERNATE(__std_remove_8)
VIDCONFER_ALTERNATE(__std_max_8i)
VIDCONFER_ALTERNATE(__std_max_8u)
VIDCONFER_ALTERNATE(__std_min_8u)
VIDCONFER_ALTERNATE(__std_min_element_f)
VIDCONFER_ALTERNATE(__std_max_element_f)
VIDCONFER_ALTERNATE(__std_minmax_element_f)
