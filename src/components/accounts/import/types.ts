export type AccountImportRoute =
  | "oauth"
  | "credentials"
  | "current"
  | "session"
  | "upload"
  | "api";
export type AccountImportRouteOption = {
  id: AccountImportRoute;
  label: string;
  description?: string;
};
