/* Gill's effects, for C and C++ (the Gill plugins). Implemented in Rust: crates/gill-dsp-ffi.
 *
 * Threads:
 *  - gill_kind_*, gill_param_* and the curve functions are pure: any thread.
 *  - A GillFx is used by one thread at a time. A plugin keeps two: one on the audio thread that
 *    makes the sound, and a silent one on the UI thread for drawing (the EQ curve, the delay time).
 *  - gill_fx_process never allocates, locks or waits. gill_fx_create and gill_fx_prepare allocate.
 *  - A GillIrSender belongs to the UI thread.
 *
 * Text is UTF-8. Functions that write text copy into (buffer, size), cut on a character boundary
 * and always terminated, and return the full length (so a bigger buffer can be tried).
 */

#pragma once

#include <stdbool.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Effects, by index (gill_kind_count() of them). */
enum
{
    GILL_EQ = 0,
    GILL_COMPRESSOR = 1,
    GILL_LIMITER = 2,
    GILL_SATURATOR = 3,
    GILL_DELAY = 4,
    GILL_CHORUS = 5,
    GILL_REVERB = 6,
    GILL_CONVOLVER = 7,
    GILL_TUNE = 8
};

/* Units, which decide how a value is written. */
enum
{
    GILL_UNIT_NONE = 0,
    GILL_UNIT_HZ = 1,
    GILL_UNIT_DB = 2,
    GILL_UNIT_MS = 3,
    GILL_UNIT_PERCENT = 4,
    GILL_UNIT_RATIO = 5,
    GILL_UNIT_SEMITONES = 6,
    GILL_UNIT_SECONDS = 7,
    GILL_UNIT_TOGGLE = 8, /* 0 or 1 */
    GILL_UNIT_CHOICE = 9  /* an index into the choices */
};

typedef struct GillFx GillFx;
typedef struct GillIrSender GillIrSender;

typedef struct
{
    float min, max, default_value;
    int unit;
    int log_scale;    /* knob travel is logarithmic (frequencies, times) */
    int choice_count; /* for GILL_UNIT_CHOICE */
} GillParamInfo;

/* What there is. */
int gill_kind_count (void);
size_t gill_kind_name (int kind, char* buffer, size_t size);
int gill_param_count (int kind);
bool gill_param_info (int kind, int index, GillParamInfo* out);
size_t gill_param_id (int kind, int index, char* buffer, size_t size);   /* stable, for saved sessions */
size_t gill_param_name (int kind, int index, char* buffer, size_t size);
size_t gill_param_choice (int kind, int index, int choice, char* buffer, size_t size);
size_t gill_param_format (int kind, int index, float value, char* buffer, size_t size);
float gill_param_to_normalized (int kind, int index, float value);
float gill_param_from_normalized (int kind, int index, float position);

/* An instance, at its defaults. */
GillFx* gill_fx_create (int kind);
void gill_fx_destroy (GillFx* fx);
void gill_fx_prepare (GillFx* fx, double sample_rate, int max_block);
void gill_fx_reset (GillFx* fx);
void gill_fx_set_param (GillFx* fx, int index, float value); /* in its units: Hz, dB, ms... */
float gill_fx_param (const GillFx* fx, int index);
void gill_fx_set_tempo (GillFx* fx, double bpm);
void gill_fx_process (GillFx* fx, float* left, float* right, int frames);
int gill_fx_latency (const GillFx* fx);
/* Readouts: compressor and limiter 0 = gain reduction dB, 1 = input peak dBFS, 2 = output peak
   dBFS; delay 0 = the time in use in ms. */
float gill_fx_meter (const GillFx* fx, int index);
/* The EQ's response in dB at a frequency (0 for other effects). */
double gill_fx_response_db (const GillFx* fx, double freq);

/* Curves for drawing. */
float gill_compressor_curve (float input_db, float threshold, float ratio, float knee);
float gill_saturator_curve (int type, float x);
/* Peak envelope (0..1) of a built-in convolver space into out[points]; returns its length in
   seconds. Allocates: once, off the audio thread. */
double gill_convolver_builtin_envelope (int index, double sample_rate, float* out, int points);

/* Your own impulse responses (convolver only). Take the sender once, on the UI thread. */
GillIrSender* gill_convolver_take_sender (GillFx* fx);
bool gill_ir_sender_send (GillIrSender* sender, const float* left, const float* right, int frames,
                          double sample_rate, const char* name);
void gill_ir_sender_collect (GillIrSender* sender);
void gill_ir_sender_destroy (GillIrSender* sender);

#ifdef __cplusplus
}
#endif
