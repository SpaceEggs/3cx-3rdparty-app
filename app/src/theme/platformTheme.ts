import type { OS, ViewStyle } from "nsh";
export const mobile = (os: OS) => os === "android" || os === "ios";
export const columns = (os: OS, width: number) => (!mobile(os) && width >= 780 ? 2 : 1);
export function platformTheme(os: OS, dark: boolean) {
  const apple = os === "macos" || os === "ios",
    windows = os === "windows",
    android = os === "android";
  const radius = windows ? 8 : 12;
  const surface = dark ? "#000000" : "#ffffff";
  const tint = dark ? "#1c1c1e" : "#f2f3f7";
  const border = dark ? "#29292c" : "#e6e7eb";
  const canvas: ViewStyle = { backgroundColor: surface };
  const panel: ViewStyle = { backgroundColor: surface };
  const capsule: ViewStyle = { backgroundColor: tint, borderRadius: radius };
  const popover: ViewStyle = {
    backgroundColor: dark ? "#1c1c1e" : surface,
    borderRadius: 16,
    borderWidth: 1,
    borderColor: border,
    boxShadow: "0 8px 26px rgba(0, 0, 0, 0.14)",
  };
  return {
    dark, canvas, panel, capsule, popover, windows, android, apple, radius, surface, tint, border,
    accent: dark ? "#149bff" : "#007aff",
    ink: dark ? "#ffffff" : "#101114",
    secondary: dark ? "#a5a5ab" : "#6e7078",
    selected: dark ? "#072743" : "#e5f1ff",
    danger: dark ? "#ff545b" : "#e6333b",
  };
}
