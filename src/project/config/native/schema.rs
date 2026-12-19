//! Start with the shared v1 parser, then describe the narrower native
//! surface without changing the editor contract of the released CLI.
use serde_json::json;

#[test]
fn native_schema_tracks_project_files() {
    let mut schema = json!(schemars::schema_for!(super::super::File));
    schema["description"] = "Services and data for a native Parcela checkout. Review the plan with parcela init before starting.".into();
    let fields = &mut schema["properties"];
    fields.as_object_mut().unwrap().remove("tasks").unwrap();
    fields["project"]["description"] =
        "Project label. Use the exact URLs returned by parcela status.".into();
    fields["env"]["description"] =
        "Variables for services and hooks. Reference runtime values with ${NAME}.".into();
    fields["services"]["description"] =
        "HTTP services, workers and private dependencies, keyed by name.".into();
    fields["services"]["minProperties"] = 1.into();
    let label = fields["project"]["pattern"].clone();
    fields["services"]["propertyNames"] =
        json!({"pattern": label, "not": {"enum": ["setup", "prestart"]}});
    let variable = json!({
        "pattern": "^[a-zA-Z_][a-zA-Z0-9_]*$",
        "not": {"anyOf": [{"pattern": "^PARCELA_"}, {"enum": ["HOST", "PORT", "COMPOSE_PROJECT_NAME"]}]}
    });
    fields["env"]["propertyNames"] = variable.clone();

    let defs = schema["$defs"].as_object_mut().unwrap();
    for unsupported in ["Task", "TaskCommand", "ComposeHttp"] {
        defs.remove(unsupported).unwrap();
    }
    let hooks = &mut defs.get_mut("Hooks").unwrap()["properties"];
    hooks["setup"]["description"] = "Runs once for fresh workspace data.".into();
    hooks["prestart"]["description"] = "Runs on each start after setup.".into();
    hooks["teardown"]["description"] =
        "Requires separate local approval after stopping. Unavailable with Compose.".into();
    let http = &mut defs.get_mut("Http").unwrap()["properties"];
    http["subdomain"]["pattern"] = label;
    http["subdomain"]["description"] =
        "Endpoint label. Omit on exactly one HTTP service for the workspace URL.".into();
    http["wildcard"] =
        json!({"const": false, "description": "Native routes require exact hostnames."});

    let compose = defs.get_mut("FileCompose").unwrap();
    compose["required"] = json!(["file", "services"]);
    let options = &mut compose["properties"];
    options.as_object_mut().unwrap().remove("http").unwrap();
    options["file"]["pattern"] = json!(r"^[^/:]+$");
    options["file"]["description"] = "Compose filename at the checkout root.".into();
    let services = &mut options["services"];
    services.as_object_mut().unwrap().remove("default");
    services["minItems"] = 1.into();
    services["maxItems"] = super::MAX_COMPOSE_SERVICES.into();
    services["uniqueItems"] = true.into();
    services["items"]["pattern"] = "^[a-zA-Z0-9][a-zA-Z0-9_.-]*$".into();
    services["items"]["maxLength"] = super::MAX_COMPOSE_NAME.into();

    let service = defs.get_mut("FileService").unwrap();
    service["description"] = "A supervised command or a private dependency.".into();
    let fields = &mut service["properties"];
    fields["env"]["propertyNames"] = variable;
    fields["working_dir"]["not"] = json!({"pattern": r"^/|(^|/)\.\.(/|$)"});
    fields["compose"]["description"] =
        "One rootless Linux Compose dependency alongside host commands. No published ports.".into();
    for key in ["command", "healthcheck", "stop"] {
        fields[key]["pattern"] = json!(r"\S");
    }
    service["oneOf"] = json!([
        {
            "required": ["command"],
            "properties": {"command": {"type": "string"}, "compose": {"type": "null"}},
            "not": {"required": ["http", "healthcheck"], "properties": {"http":{"type":"object"}, "healthcheck":{"type":"string"}}}
        },
        {
            "required": ["compose"],
            "properties": {
                "compose": {"type": "object"}, "command": {"type": "null"},
                "depends_on": {"maxItems": 0}, "env": {"maxProperties": 0},
                "http": {"type": "null"}, "healthcheck": {"type": "null"},
                "stop": {"type": "null"}, "working_dir": {"type": "null"}
            }
        }
    ]);
    crate::machine::schema::check("project-v1", schema);
}
