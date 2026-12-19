import type { OS, ViewStyle } from "nsh";
export const mobile = (os: OS) => os === "android" || os === "ios";
export const columns = (os: OS, width: number) => (!mobile(os) && width >= 780 ? 2 : 1);
export function platformTheme(os: OS, dark: boolean) {
  const apple = os === "macos" || os === "ios",
    windows = os === "windows",
    android = os === "android";
  const radius = windows ? 8 : apple ? 24 : 20;
  const surface = dark ? "#202737" : "#ffffff";
  const tint = dark ? "#303c50" : "#edf2fa";
  const accent = windows
    ? dark
      ? "#60cdff"
      : "#0067c0"
    : android
      ? dark
        ? "#c4c6ff"
        : "#484da1"
      : dark
        ? "#79bcff"
        : "#0064d9";
  const panel: ViewStyle = apple
    ? { glassEffect: "regular", borderRadius: radius }
    : { backgroundColor: android ? (dark ? "#242431" : "#f3f2fc") : surface, borderRadius: radius };
  const capsule: ViewStyle = apple
    ? { glassEffect: "clear", borderRadius: 40 }
    : { backgroundColor: tint, borderRadius: windows ? 6 : 40 };
  const canvas: ViewStyle = apple
    ? {
        backgroundImage: dark
          ? "linear-gradient(145deg, #142945 0%, #392d44 45%, #10182d 100%)"
          : "linear-gradient(145deg, #c0dcfb 0%, #fff0e7 38%, #b4cfff 68%, #849de0 100%)",
      }
    : { backgroundColor: windows ? (dark ? "#17191ccc" : "#f3f5f8bb") : dark ? "#15151f" : "#faf9ff" };
  const popover: ViewStyle = {
    backgroundColor: dark ? "#1d2434f2" : "#ffffffef",
    backdropFilter: "blur(24px)",
    borderRadius: 18,
    borderWidth: 1,
    borderColor: dark ? "#ffffff26" : "#1823381a",
    boxShadow: dark
      ? "0 12px 32px rgba(0, 0, 0, 0.45)"
      : "0 12px 32px rgba(15, 23, 42, 0.16)",
  };
  return {
    dark,
    canvas,
    panel,
    capsule,
    popover,
    windows,
    android,
    apple,
    radius,
    surface,
    tint,
    accent,
    ink: dark ? "#f4f6ff" : "#182338",
    secondary: dark ? "#c0cadd" : "#505e73",
    selected: android ? (dark ? "#414572" : "#dfe0ff") : dark ? "#284465" : "#d9eaff",
    border: dark ? "#ffffff26" : "#1823381a",
    danger: dark ? "#ff9298" : "#bb2034",
  };
}
