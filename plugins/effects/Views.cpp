#include "Views.h"

namespace gill
{
std::unique_ptr<EffectView> createView (EffectProcessor& p)
{
    auto view = [&]() -> std::unique_ptr<EffectView>
    {
        switch (p.kind)
        {
            case GILL_EQ: return makeEqView (p);
            case GILL_COMPRESSOR: return makeCompressorView (p);
            case GILL_LIMITER: return makeLimiterView (p);
            case GILL_SATURATOR: return makeSaturatorView (p);
            case GILL_DELAY: return makeDelayView (p);
            case GILL_CHORUS: return makeChorusView (p);
            case GILL_REVERB: return makeReverbView (p);
            case GILL_TUNE: return makeTuneView (p);
            default: return makeConvolverView (p);
        }
    }();

    // The size was set while only the base existed, so the view's own layout hasn't run yet.
    view->resized();
    view->refresh();
    return view;
}
} // namespace gill
