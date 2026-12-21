import { Screenshot } from "./Screenshot";

/** The Android screenshot (its Pixel frame is part of the image) beside the iPhone screenshot in a drawn frame. */
export function PhonePair() {
  return (
    <div className="phone-pair">
      <Screenshot name="androidBots" className="device-pixel" />
      <span className="device-iphone">
        <Screenshot name="iosChat" className="device-screen" />
        <span className="device-island" aria-hidden="true" />
      </span>
    </div>
  );
}
