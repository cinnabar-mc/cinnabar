package authcache

import "strings"

// unknownDeviceForm is the form retail Windows clients report when the manufacturer set none.
const unknownDeviceForm = "Unknown"

// desktopDeviceModel formats a PC like retail Windows clients: "<product> <manufacturer> (<form>)".
// Firmware placeholders are kept, as retail does. Without any firmware name the model stays empty.
func desktopDeviceModel(product, manufacturer, form string) string {
	name := strings.TrimSpace(strings.TrimSpace(product) + " " + strings.TrimSpace(manufacturer))
	if name == "" {
		return ""
	}
	if form = strings.TrimSpace(form); form == "" {
		form = unknownDeviceForm
	}
	return name + " (" + form + ")"
}

// androidDeviceModel formats a device like the retail Android client: the upper-case manufacturer
// before the model, or the whole model in upper case when it already starts with the manufacturer.
func androidDeviceModel(manufacturer, model string) string {
	manufacturer, model = strings.TrimSpace(manufacturer), strings.TrimSpace(model)
	if model == "" {
		return ""
	}
	if strings.HasPrefix(model, manufacturer) && manufacturer != "" {
		return strings.ToUpper(model)
	}
	return strings.TrimSpace(strings.ToUpper(manufacturer) + " " + model)
}
