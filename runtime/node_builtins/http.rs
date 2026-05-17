use super::{NodeBuiltinExportDescriptor, NodeBuiltinFunction, NodeBuiltinModuleDescriptor, NodeBuiltinObjectPropertyDescriptor, NodeBuiltinValueDescriptor};

pub const METHODS: [&str; 35] = [
    "ACL", "BIND", "CHECKOUT", "CONNECT", "COPY", "DELETE", "GET", "HEAD", "LINK",
    "LOCK", "M-SEARCH", "MERGE", "MKACTIVITY", "MKCALENDAR", "MKCOL", "MOVE",
    "NOTIFY", "OPTIONS", "PATCH", "POST", "PROPFIND", "PROPPATCH", "PURGE", "PUT",
    "QUERY", "REBIND", "REPORT", "SEARCH", "SOURCE", "SUBSCRIBE", "TRACE", "UNBIND",
    "UNLINK", "UNLOCK", "UNSUBSCRIBE",
];

pub const STATUS_CODES: [NodeBuiltinObjectPropertyDescriptor; 20] = [
    NodeBuiltinObjectPropertyDescriptor { name: "100", value: NodeBuiltinValueDescriptor::String("Continue") },
    NodeBuiltinObjectPropertyDescriptor { name: "101", value: NodeBuiltinValueDescriptor::String("Switching Protocols") },
    NodeBuiltinObjectPropertyDescriptor { name: "200", value: NodeBuiltinValueDescriptor::String("OK") },
    NodeBuiltinObjectPropertyDescriptor { name: "201", value: NodeBuiltinValueDescriptor::String("Created") },
    NodeBuiltinObjectPropertyDescriptor { name: "204", value: NodeBuiltinValueDescriptor::String("No Content") },
    NodeBuiltinObjectPropertyDescriptor { name: "301", value: NodeBuiltinValueDescriptor::String("Moved Permanently") },
    NodeBuiltinObjectPropertyDescriptor { name: "302", value: NodeBuiltinValueDescriptor::String("Found") },
    NodeBuiltinObjectPropertyDescriptor { name: "304", value: NodeBuiltinValueDescriptor::String("Not Modified") },
    NodeBuiltinObjectPropertyDescriptor { name: "307", value: NodeBuiltinValueDescriptor::String("Temporary Redirect") },
    NodeBuiltinObjectPropertyDescriptor { name: "308", value: NodeBuiltinValueDescriptor::String("Permanent Redirect") },
    NodeBuiltinObjectPropertyDescriptor { name: "400", value: NodeBuiltinValueDescriptor::String("Bad Request") },
    NodeBuiltinObjectPropertyDescriptor { name: "401", value: NodeBuiltinValueDescriptor::String("Unauthorized") },
    NodeBuiltinObjectPropertyDescriptor { name: "403", value: NodeBuiltinValueDescriptor::String("Forbidden") },
    NodeBuiltinObjectPropertyDescriptor { name: "404", value: NodeBuiltinValueDescriptor::String("Not Found") },
    NodeBuiltinObjectPropertyDescriptor { name: "405", value: NodeBuiltinValueDescriptor::String("Method Not Allowed") },
    NodeBuiltinObjectPropertyDescriptor { name: "409", value: NodeBuiltinValueDescriptor::String("Conflict") },
    NodeBuiltinObjectPropertyDescriptor { name: "429", value: NodeBuiltinValueDescriptor::String("Too Many Requests") },
    NodeBuiltinObjectPropertyDescriptor { name: "500", value: NodeBuiltinValueDescriptor::String("Internal Server Error") },
    NodeBuiltinObjectPropertyDescriptor { name: "502", value: NodeBuiltinValueDescriptor::String("Bad Gateway") },
    NodeBuiltinObjectPropertyDescriptor { name: "503", value: NodeBuiltinValueDescriptor::String("Service Unavailable") },
];

const EXPORTS: [NodeBuiltinExportDescriptor; 7] = [
    NodeBuiltinExportDescriptor { export_name: "METHODS", value: NodeBuiltinValueDescriptor::StringArray(&METHODS) },
    NodeBuiltinExportDescriptor { export_name: "STATUS_CODES", value: NodeBuiltinValueDescriptor::Object(&STATUS_CODES) },
    NodeBuiltinExportDescriptor { export_name: "defaultPort", value: NodeBuiltinValueDescriptor::Number(80) },
    NodeBuiltinExportDescriptor { export_name: "get", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::HttpGet) },
    NodeBuiltinExportDescriptor { export_name: "request", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::HttpRequest) },
    NodeBuiltinExportDescriptor { export_name: "validateHeaderName", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::HttpValidateHeaderName) },
    NodeBuiltinExportDescriptor { export_name: "validateHeaderValue", value: NodeBuiltinValueDescriptor::Function(NodeBuiltinFunction::HttpValidateHeaderValue) },
];

pub const MODULE: NodeBuiltinModuleDescriptor = NodeBuiltinModuleDescriptor {
    canonical_specifier: "http",
    exports: &EXPORTS,
};