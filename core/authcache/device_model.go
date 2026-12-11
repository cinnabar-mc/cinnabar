package authcache

import "strings"

// cleanDeviceModelPart trims a firmware identity field and drops common OEM placeholder strings.
func cleanDeviceModelPart(raw string) string {
	value := strings.TrimSpace(raw)
	switch strings.ToLower(value) {
	case "", "to be filled by o.e.m.", "default string", "system manufacturer", "system product name", "system version", "o.e.m.", "none", "not applicable", "n/a", "sku":
		return ""
	default:
		return value
	}
}

// formatWindowsDeviceModel formats SystemManufacturer and SystemProductName to match Windows
// EasClientDeviceInformation ("<Manufacturer> <Product>") without duplicating a shared prefix.
func formatWindowsDeviceModel(manufacturer, product string) string {
	mfg := cleanDeviceModelPart(manufacturer)
	prod := cleanDeviceModelPart(product)
	switch {
	case mfg == "":
		return prod
	case prod == "":
		return mfg
	case strings.EqualFold(prod, mfg):
		return prod
	case len(prod) > len(mfg) && strings.EqualFold(prod[:len(mfg)], mfg) && prod[len(mfg)] == ' ':
		return prod
	default:
		return mfg + " " + prod
	}
}
